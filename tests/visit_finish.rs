//! M4 acceptance criteria 1–5, 11, 12: finalize, amend, automatic finalize, the 2×24 h
//! rule, consent, the allergy warning and the outbox; also late entry and late files.
//! Synthetic data only.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use common::{Client, TestDb, add_regions, add_user, admin_client, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role};
use dentalicord::i18n::Locale;
use dentalicord::jobs::{AUTO_FINALIZE_AT, Every, WIB, latest_due};
use dentalicord::patients::identity::today_wib;
use dentalicord::refdata::{Kind, load};
use dentalicord::visits::lifecycle::{self, Blocker, FinalizeOutcome};
use dentalicord::visits::{self, VisitHead};
use dentalicord::web::AppState;
use time::{Duration, OffsetDateTime};

const PW: &str = "kopi susu di teras";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

async fn load_ref(db: &TestDb, kind: Kind, file: Option<&str>) {
    let mut tx = db.owner.begin().await.unwrap();
    let path = file.map(fixture);
    load(&mut tx, kind, path.as_deref(), "test").await.unwrap();
    tx.commit().await.unwrap();
}

struct Setup {
    db: TestDb,
    st: AppState,
    admin: Client,
    admin_id: i64,
    asst: Client,
    patients: Vec<i64>,
}

/// Reference data, an Admin (2FA), an Assistant and three synthetic patients.
async fn setup() -> Setup {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    load_ref(&db, Kind::Icd10, Some("icd10-sample.xml")).await;
    load_ref(&db, Kind::Icd9cm, Some("icd9cm-sample.txt")).await;
    load_ref(&db, Kind::Odontogram, None).await;
    let st = state(&db);
    let (admin, admin_id) = admin_client(&db, &st, "drg.ayu", PW).await;
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut asst = Client::new(st.clone());
    asst.login("sari", PW).await;
    let sari = user(&db, sari).await;
    let mut patients = vec![];
    for p in &dentalicord::dev::synth::generate(3, 0, 11)
        .unwrap()
        .patients
    {
        let i = form_from(p).validate(today_wib()).unwrap();
        let mut tx = st.db.begin().await.unwrap();
        let (id, _) =
            dentalicord::patients::create(&mut tx, &st.keys, &sari, &ClientInfo::default(), &i)
                .await
                .unwrap();
        tx.commit().await.unwrap();
        patients.push(id);
    }
    Setup {
        db,
        st,
        admin,
        admin_id,
        asst,
        patients,
    }
}

fn id_after(loc: &str, prefix: &str) -> i64 {
    loc.trim_start_matches(prefix)
        .split(['/', '?'])
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// "Start visit" on the patient page; returns the visit id.
async fn start(s: &mut Setup, patient: i64, insurance: &str) -> i64 {
    common::allergies_asked(&s.db, patient).await;
    let r = s
        .admin
        .post(
            &format!("/patients/{patient}/visits"),
            &[("insurance", insurance)],
        )
        .await;
    id_after(&r.location.unwrap(), "/visits/")
}

/// A catalogue item through Settings; returns its id.
async fn item(
    s: &mut Setup,
    name: &str,
    code: &str,
    price: &str,
    consent: bool,
    bpjs: bool,
) -> i64 {
    let mut f = vec![
        ("name", name),
        ("default_code", code),
        ("suggested_price", price),
        ("is_active", "on"),
    ];
    if consent {
        f.push(("requires_consent", "on"));
    }
    if bpjs {
        f.push(("bpjs_covered", "on"));
    }
    let r = s.admin.post("/settings/catalogue", &f).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    id_after(&r.location.unwrap(), "/settings/catalogue/")
}

async fn add_procedure(s: &mut Setup, visit: i64, item: Option<i64>, code: &str) {
    let item = item.map(|i| i.to_string()).unwrap_or_default();
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/procedures"),
            &[
                ("price_item_id", item.as_str()),
                ("code", code),
                ("teeth", "36"),
            ],
        )
        .await;
    let loc = r.location.unwrap();
    assert!(loc.ends_with("msg=proc_added"), "{loc}");
}

async fn finalize(s: &mut Setup, visit: i64) -> String {
    s.admin
        .post(&format!("/visits/{visit}/finalize"), &[])
        .await
        .location
        .unwrap()
}

async fn head(s: &Setup, visit: i64) -> VisitHead {
    let mut conn = s.st.db.acquire().await.unwrap();
    visits::head(&mut conn, visit).await.unwrap().unwrap()
}

async fn outbox(s: &Setup, visit: i64) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT event::text FROM outbox_event WHERE entity_id = $1 AND event::text LIKE 'visit_%' ORDER BY id",
    )
    .bind(visit)
    .fetch_all(&s.db.owner)
    .await
    .unwrap()
}

async fn snapshot(s: &Setup, revision_id: i64) -> Vec<lifecycle::SnapField> {
    let mut conn = s.st.db.acquire().await.unwrap();
    lifecycle::snapshot(&mut conn, revision_id, Locale::En)
        .await
        .unwrap()
}

/// A visit with content in every step: anamnesis, a diagnosis, a procedure, a prescription
/// line and a plan.
async fn fill(s: &mut Setup, visit: i64) {
    s.admin
        .post(
            &format!("/visits/{visit}/anamnesis"),
            &[
                ("complaint", "Gigi belakang ngilu"),
                ("since_when", "2 minggu"),
            ],
        )
        .await;
    s.admin
        .post(
            &format!("/visits/{visit}/diagnoses"),
            &[("code", "K02.1"), ("teeth", "36")],
        )
        .await;
    add_procedure(s, visit, None, "23.20").await;
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/prescription"),
            &[
                ("drug_name", "Parasetamol"),
                ("strength", "500 mg"),
                ("dosage_form", "tablet"),
                ("quantity", "10"),
                ("signa", "3 x 1 sesudah makan"),
                ("dispensing", "in_house"),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=rx_added"));
    s.admin
        .post(
            &format!("/visits/{visit}/plan"),
            &[("next_visit_plan", "Kontrol tambalan")],
        )
        .await;
}

// --- Criteria 1 and 12 ---------------------------------------------------------------------

#[tokio::test]
async fn a_finalized_visit_cannot_be_changed_by_any_route_or_by_sql() {
    let mut s = setup().await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    fill(&mut s, v).await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    let h = head(&s, v).await;
    assert!(!h.is_draft());
    let before = snapshot(&s, h.revision_id).await;
    assert!(before.len() >= 6, "{before:?}");
    // Criterion 12: one outbox event, VisitFinalized.
    assert_eq!(outbox(&s, v).await, ["visit_finalized"]);

    // Every clinical route of the visit answers "finalized" and changes nothing.
    let (pid, lid, did): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT max(id) FROM visit_procedure), (SELECT max(id) FROM prescription_item),
                (SELECT max(id) FROM visit_diagnosis)",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    let posts: Vec<(String, Vec<(&str, &str)>)> = vec![
        (
            format!("/visits/{v}/anamnesis"),
            vec![("complaint", "lain")],
        ),
        (format!("/visits/{v}/extraoral"), vec![("face", "x")]),
        (format!("/visits/{v}/intraoral"), vec![("ohis_di", "1")]),
        (format!("/visits/{v}/teeth/16/reset"), vec![]),
        (format!("/visits/{v}/diagnoses"), vec![("code", "K02.9")]),
        (
            format!("/visits/{v}/diagnoses/{did}"),
            vec![("action", "remove")],
        ),
        (
            format!("/visits/{v}/consent"),
            vec![("signer_name", "Siapa"), ("decision", "agreed")],
        ),
        (
            format!("/visits/{v}/consent/signed"),
            vec![("action", "sign")],
        ),
        (format!("/visits/{v}/procedures"), vec![("code", "23.01")]),
        (
            format!("/visits/{v}/procedures/{pid}"),
            vec![("action", "remove")],
        ),
        (
            format!("/visits/{v}/procedures/{pid}"),
            vec![("action", "update"), ("quantity", "3")],
        ),
        (
            format!("/visits/{v}/prescription"),
            vec![
                ("drug_name", "Ibuprofen"),
                ("dosage_form", "tablet"),
                ("quantity", "5"),
                ("signa", "2 x 1"),
            ],
        ),
        (
            format!("/visits/{v}/prescription/{lid}"),
            vec![("action", "remove")],
        ),
        (
            format!("/visits/{v}/prescription/0"),
            vec![("action", "dispensing"), ("dispensing", "pharmacy")],
        ),
        (
            format!("/visits/{v}/plan"),
            vec![("next_visit_plan", "lain")],
        ),
        (format!("/visits/{v}/finalize"), vec![]),
    ];
    for (path, fields) in &posts {
        let r = s.admin.post(path, fields).await;
        assert!(
            r.status == StatusCode::SEE_OTHER || r.status.is_client_error(),
            "{path}: {}",
            r.status
        );
        if let Some(loc) = &r.location {
            assert!(!loc.contains("msg=saved"), "{path} -> {loc}");
        }
    }
    let csrf = s.admin.csrf.clone().unwrap();
    let r = s
        .admin
        .raw(
            "POST",
            &format!("/visits/{v}/teeth/26"),
            &[
                ("content-type", "application/json"),
                ("x-csrf-token", &csrf),
            ],
            br#"{"entries":[{"code":"mis"}]}"#.to_vec(),
        )
        .await;
    assert!(r.status.is_client_error(), "{}", r.status);
    assert_eq!(snapshot(&s, h.revision_id).await, before);
    assert_eq!(head(&s, v).await.revision_no, 1);
    assert_eq!(outbox(&s, v).await, ["visit_finalized"]);

    // A direct UPDATE or DELETE fails for both database roles.
    for pool in [&s.db.owner, &s.db.app] {
        for sql in [
            "UPDATE visit_revision SET next_visit_plan = 'x' WHERE id = $1",
            "UPDATE visit_procedure SET quantity = 2 WHERE revision_id = $1",
            "DELETE FROM visit_procedure WHERE revision_id = $1",
            "UPDATE prescription_item SET signa = 'x' WHERE revision_id = $1",
            "UPDATE prescription SET dispensing = 'pharmacy' WHERE revision_id = $1",
            "UPDATE visit_diagnosis SET note = 'x' WHERE revision_id = $1",
            "UPDATE anamnesis SET complaint = 'x' WHERE revision_id = $1",
        ] {
            let r = sqlx::query(sql).bind(h.revision_id).execute(pool).await;
            assert!(r.is_err(), "{sql} succeeded");
        }
    }
    s.db.drop().await;
}

// --- Criteria 2 and 12 ---------------------------------------------------------------------

#[tokio::test]
async fn amending_needs_a_reason_and_keeps_revision_one_unchanged() {
    let mut s = setup().await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    fill(&mut s, v).await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    let rev1 = head(&s, v).await.revision_id;
    let before = snapshot(&s, rev1).await;

    // No reason: refused, nothing created.
    let r = s
        .admin
        .post(&format!("/visits/{v}/amend"), &[("reason", "  ")])
        .await;
    assert!(r.location.unwrap().ends_with("err=amend-error-reason"));
    assert_eq!(head(&s, v).await.revision_no, 1);

    let r = s
        .admin
        .post(
            &format!("/visits/{v}/amend"),
            &[("reason", "Salah tulis gigi pada diagnosis")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=amending"));
    let h2 = head(&s, v).await;
    assert_eq!((h2.revision_no, h2.is_draft()), (2, true));
    // The draft starts as a copy of revision 1.
    let copy = snapshot(&s, h2.revision_id).await;
    assert_eq!(copy, before);
    // A second amendment while the draft is open is refused.
    let r = s
        .admin
        .post(&format!("/visits/{v}/amend"), &[("reason", "lagi")])
        .await;
    assert!(r.location.unwrap().ends_with("err=amend-error-draft"));
    // The editor shows the reason.
    let page = s.admin.get(&format!("/visits/{v}/anamnesis")).await;
    assert!(page.body.contains("Salah tulis gigi pada diagnosis"));

    // Change something and finalize the amendment.
    s.admin
        .post(
            &format!("/visits/{v}/anamnesis"),
            &[
                ("complaint", "Gigi belakang kiri ngilu"),
                ("since_when", "2 minggu"),
            ],
        )
        .await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    assert_eq!(outbox(&s, v).await, ["visit_finalized", "visit_amended"]);

    // Revision 1 is unchanged and still readable.
    assert_eq!(snapshot(&s, rev1).await, before);
    let list = s.admin.get(&format!("/visits/{v}/revisions")).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(list.body.contains("Salah tulis gigi pada diagnosis"));
    let r1 = s.admin.get(&format!("/visits/{v}/revisions/1")).await;
    assert_eq!(r1.status, StatusCode::OK);
    assert!(r1.body.contains("Gigi belakang ngilu"));
    // Revision 2 shows the change against revision 1.
    let r2 = s.admin.get(&format!("/visits/{v}/revisions/2")).await;
    assert!(
        r2.body.contains("<del>Gigi belakang ngilu</del>"),
        "{}",
        r2.body
    );
    assert!(r2.body.contains("<ins>Gigi belakang kiri ngilu</ins>"));
    s.db.drop().await;
}

// --- Criterion 3 ---------------------------------------------------------------------------

#[tokio::test]
async fn drafts_are_finalized_at_2359_wib_unless_blocked() {
    let mut s = setup().await;
    let flagged = item(&mut s, "Odontektomi", "23.09", "1500000", true, false).await;
    let (p1, p2) = (s.patients[0], s.patients[1]);
    let open = start(&mut s, p1, "UMUM").await;
    fill(&mut s, open).await;
    let blocked = start(&mut s, p2, "UMUM").await;
    add_procedure(&mut s, blocked, Some(flagged), "").await;

    let created: OffsetDateTime =
        sqlx::query_scalar("SELECT created_at FROM visit_revision WHERE visit_id = $1")
            .bind(open)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    // The run before the visit was opened leaves it alone.
    let earlier = latest_due(
        Every::DailyWib(AUTO_FINALIZE_AT),
        created - Duration::seconds(1),
    );
    let (done, held) = lifecycle::auto_finalize(&s.st.db, earlier, earlier)
        .await
        .unwrap();
    assert_eq!((done, held), (0, 0));
    assert!(head(&s, open).await.is_draft());

    // The run at 23:59 WIB of the visit day (mocked) finalizes it; the blocked one stays.
    let run = latest_due(
        Every::DailyWib(AUTO_FINALIZE_AT),
        created + Duration::days(1),
    );
    assert!(run >= created);
    let local = run.to_offset(WIB);
    assert_eq!((local.hour(), local.minute()), (23, 59));
    let (done, held) = lifecycle::auto_finalize(&s.st.db, run, run + Duration::seconds(5))
        .await
        .unwrap();
    assert_eq!((done, held), (1, 1));
    assert!(!head(&s, open).await.is_draft());
    assert!(head(&s, blocked).await.is_draft());
    let by: Option<i64> =
        sqlx::query_scalar("SELECT finalized_by FROM visit_revision WHERE visit_id = $1")
            .bind(open)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(by, None, "finalized by the system");
    assert_eq!(outbox(&s, open).await, ["visit_finalized"]);
    assert!(outbox(&s, blocked).await.is_empty());

    // The blocked draft is listed for Admin as needing attention (D-080).
    let mut conn = s.st.db.acquire().await.unwrap();
    let list = lifecycle::needs_attention(&mut conn, run, run + Duration::hours(1))
        .await
        .unwrap();
    drop(conn);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].visit_id, blocked);
    assert!(matches!(list[0].blockers[0], Blocker::Consent(_)));
    s.db.drop().await;
}

// --- Criterion 4 ---------------------------------------------------------------------------

#[tokio::test]
async fn an_amendment_after_48_hours_needs_the_facility_heads_approval() {
    let mut s = setup().await;
    let admin = user(&s.db, s.admin_id).await;
    let cl = ClientInfo::default();
    for (hours, late) in [(47, false), (49, true)] {
        let p = s.patients[if late { 1 } else { 0 }];
        let v = start(&mut s, p, "UMUM").await;
        fill(&mut s, v).await;
        assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
        let r = s
            .admin
            .post(
                &format!("/visits/{v}/amend"),
                &[("reason", "Koreksi catatan")],
            )
            .await;
        assert!(r.location.unwrap().ends_with("msg=amending"));
        let created: OffsetDateTime =
            sqlx::query_scalar("SELECT created_at FROM visit WHERE id = $1")
                .bind(v)
                .fetch_one(&s.db.owner)
                .await
                .unwrap();
        let now = created + Duration::hours(hours);
        let h = head(&s, v).await;

        let mut tx = s.st.db.begin().await.unwrap();
        let out = lifecycle::finalize(&mut tx, Some(&admin), &cl, &h, false, now)
            .await
            .unwrap();
        if late {
            assert_eq!(out, FinalizeOutcome::Blocked(vec![Blocker::LateApproval]));
            tx.rollback().await.unwrap();
            let mut tx = s.st.db.begin().await.unwrap();
            let out = lifecycle::finalize(&mut tx, Some(&admin), &cl, &h, true, now)
                .await
                .unwrap();
            assert_eq!(out, FinalizeOutcome::Finalized);
            tx.commit().await.unwrap();
        } else {
            assert_eq!(out, FinalizeOutcome::Finalized);
            tx.commit().await.unwrap();
        }
        let (is_late, approved_by): (bool, Option<i64>) = sqlx::query_as(
            "SELECT is_late_correction, correction_approved_by FROM visit_revision WHERE id = $1",
        )
        .bind(h.revision_id)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
        assert_eq!(is_late, late, "{hours} h");
        assert_eq!(approved_by, late.then_some(s.admin_id), "{hours} h");
        if late {
            let list = s.admin.get(&format!("/visits/{v}/revisions")).await;
            assert!(list.body.contains("drg.ayu") || list.body.contains("badge warn"));
        }
    }
    s.db.drop().await;
}

// --- Criterion 5 ---------------------------------------------------------------------------

async fn save_consent(s: &mut Setup, v: i64, decision: &str) {
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/consent"),
            &[
                ("procedure_text", "Odontektomi gigi 38"),
                ("item_risk", "Bengkak dan nyeri"),
                ("given_risk", "on"),
                ("signer_name", "Pasien sendiri"),
                ("signer_relationship", "pasien sendiri"),
                ("decision", decision),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"), "{}", r.body);
}

async fn sign(s: &mut Setup, v: i64) {
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/consent/signed"),
            &[("action", "sign")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=signed"));
}

#[tokio::test]
async fn flagged_procedures_and_bpjs_self_pay_need_signed_consent() {
    let mut s = setup().await;
    let flagged = item(&mut s, "Odontektomi", "23.09", "1500000", true, false).await;
    let plain = item(&mut s, "Tambal komposit", "23.20", "300000", false, false).await;
    let bpjs_item = item(&mut s, "Cabut gigi", "23.01", "150000", false, true).await;
    let [p1, p2, p3] = [s.patients[0], s.patients[1], s.patients[2]];

    // A plain visit finalizes without consent.
    let v = start(&mut s, p1, "UMUM").await;
    add_procedure(&mut s, v, Some(plain), "").await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));

    // A flagged procedure blocks until the consent is agreed and signed.
    let v = start(&mut s, p2, "UMUM").await;
    add_procedure(&mut s, v, Some(flagged), "").await;
    assert!(finalize(&mut s, v).await.ends_with("msg=blocked"));
    let page = s.admin.get(&format!("/visits/{v}/finish")).await;
    assert!(page.body.contains("Odontektomi"));
    save_consent(&mut s, v, "agreed").await;
    assert!(finalize(&mut s, v).await.ends_with("msg=blocked"));
    sign(&mut s, v).await;
    // A refused consent still blocks.
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/consent/signed"),
            &[("action", "unsign")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=unsigned"));
    save_consent(&mut s, v, "refused").await;
    sign(&mut s, v).await;
    assert!(finalize(&mut s, v).await.ends_with("msg=blocked"));
    s.admin
        .post(
            &format!("/visits/{v}/consent/signed"),
            &[("action", "unsign")],
        )
        .await;
    save_consent(&mut s, v, "agreed").await;
    // A procedure added after signing is not covered until signed again.
    sign(&mut s, v).await;
    add_procedure(&mut s, v, Some(flagged), "").await;
    assert!(finalize(&mut s, v).await.ends_with("msg=blocked"));
    s.admin
        .post(
            &format!("/visits/{v}/consent/signed"),
            &[("action", "unsign")],
        )
        .await;
    sign(&mut s, v).await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    assert_eq!(outbox(&s, v).await, ["visit_finalized"]);

    // A BPJS visit: a BPJS-covered line needs no consent; a self-pay line does.
    let v = start(&mut s, p3, "BPJS").await;
    add_procedure(&mut s, v, Some(bpjs_item), "").await;
    s.admin.post(&format!("/visits/{v}/invoice"), &[]).await;
    let inv: i64 = sqlx::query_scalar("SELECT id FROM invoice WHERE visit_id = $1")
        .bind(v)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    let mut conn = s.st.db.acquire().await.unwrap();
    let h = head(&s, v).await;
    let none = lifecycle::blockers(&mut conn, &h, false, OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert!(none.is_empty(), "{none:?}");
    drop(conn);
    let r = s
        .admin
        .post(
            &format!("/invoices/{inv}"),
            &[
                ("action", "add_line"),
                ("description", "Tambal estetik"),
                ("quantity", "1"),
                ("unit_price", "250000"),
                ("coverage", "self_pay"),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=inv_saved"));
    assert!(finalize(&mut s, v).await.ends_with("msg=blocked"));
    let page = s.admin.get(&format!("/visits/{v}/consent")).await;
    assert!(
        page.body.contains("pasien BPJS membayar sendiri")
            || page.body.contains("BPJS patient pays")
    );
    save_consent(&mut s, v, "agreed").await;
    sign(&mut s, v).await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    s.db.drop().await;
}

// --- Criterion 11 --------------------------------------------------------------------------

#[tokio::test]
async fn a_drug_matching_an_active_allergen_shows_the_warning() {
    let mut s = setup().await;
    let p = s.patients[0];
    let r = s
        .admin
        .post(
            &format!("/patients/{p}/allergies"),
            &[("allergen", "Amoksisilin"), ("reaction", "ruam")],
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let v = start(&mut s, p, "UMUM").await;
    for (drug, form) in [("Amoksisilin", "capsule"), ("Parasetamol", "tablet")] {
        let r = s
            .admin
            .post(
                &format!("/visits/{v}/prescription"),
                &[
                    ("drug_name", drug),
                    ("strength", "500 mg"),
                    ("dosage_form", form),
                    ("quantity", "15"),
                    ("signa", "3 x 1"),
                    ("dispensing", "pharmacy"),
                ],
            )
            .await;
        assert!(r.location.unwrap().ends_with("msg=rx_added"));
    }
    let page = s.admin.get(&format!("/visits/{v}/prescription")).await;
    // Once, on the Amoksisilin line (the header banner is the other "alert danger").
    let warnings = page
        .body
        .matches("Perhatian: pasien alergi Amoksisilin.")
        .count()
        + page
            .body
            .matches("Warning: the patient is allergic to Amoksisilin.")
            .count();
    assert_eq!(warnings, 1, "{}", page.body);
    // The warning does not block saving: both lines are there.
    assert!(page.body.contains("Parasetamol 500 mg"));
    s.db.drop().await;
}

/// D-091: an English spelling matches the Indonesian allergen, and a brand matches its
/// group (the 2026-12-20 flow check gave no warning for Amoxicillin vs Amoksisilin).
#[tokio::test]
async fn other_spellings_and_brands_of_the_allergen_show_the_warning() {
    let mut s = setup().await;
    let p = s.patients[0];
    s.admin
        .post(
            &format!("/patients/{p}/allergies"),
            &[("allergen", "Amoksisilin")],
        )
        .await;
    let v = start(&mut s, p, "UMUM").await;
    for drug in ["Amoxicillin", "Augmentin", "Parasetamol"] {
        s.admin
            .post(
                &format!("/visits/{v}/prescription"),
                &[
                    ("drug_name", drug),
                    ("strength", "500 mg"),
                    ("dosage_form", "tablet"),
                    ("quantity", "10"),
                    ("signa", "3 x 1"),
                    ("dispensing", "pharmacy"),
                ],
            )
            .await;
    }
    let page = s.admin.get(&format!("/visits/{v}/prescription")).await;
    let warnings = page.body.matches("pasien alergi Amoksisilin.").count()
        + page.body.matches("allergic to Amoksisilin.").count();
    assert_eq!(warnings, 2, "{}", page.body);
    // Picking a drug from the list fills the form on screen: its defaults ride on the option.
    assert!(page.body.contains("data-drug-pick"));
    assert!(
        page.body
            .contains(r#"data-drug_name="Clindamycin" data-strength="300 mg" data-dosage_form=""#),
        "{}",
        page.body
    );
    s.db.drop().await;
}

/// D-091: allergies never asked block finalize, warn on the prescription step and cannot
/// be confirmed in the anamnesis; recording them from the visit returns to the same step.
#[tokio::test]
async fn allergies_not_asked_block_finalize_until_recorded_from_the_visit() {
    let mut s = setup().await;
    let p = s.patients[2];
    // Not through `start`, which records "no known allergies".
    let r = s
        .admin
        .post(&format!("/patients/{p}/visits"), &[("insurance", "UMUM")])
        .await;
    let v = id_after(&r.location.unwrap(), "/visits/");
    fill(&mut s, v).await;

    let page = s.admin.get(&format!("/visits/{v}/prescription")).await;
    assert!(
        page.body.contains("Alergi pasien belum ditanyakan.")
            || page.body.contains("allergies have not been asked"),
        "{}",
        page.body
    );
    let page = s.admin.get(&format!("/visits/{v}/anamnesis")).await;
    assert!(page.body.contains(r#"name="allergy_confirmed" disabled"#));
    // A crafted post cannot confirm the list either.
    s.admin
        .post(
            &format!("/visits/{v}/anamnesis"),
            &[("complaint", "Gigi berlubang"), ("allergy_confirmed", "on")],
        )
        .await;
    let confirmed: bool = sqlx::query_scalar(
        "SELECT a.allergy_confirmed FROM anamnesis a
         JOIN visit_revision r ON r.id = a.revision_id WHERE r.visit_id = $1",
    )
    .bind(v)
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert!(!confirmed);

    assert!(finalize(&mut s, v).await.ends_with("msg=blocked"));
    let page = s.admin.get(&format!("/visits/{v}/finish")).await;
    assert!(
        page.body.contains("Alergi pasien belum ditanyakan. Catat")
            || page.body.contains("allergies have not been asked. Record"),
        "{}",
        page.body
    );

    // From the visit header: back to the same step.
    let r = s
        .admin
        .post(
            &format!("/patients/{p}/allergy-status"),
            &[
                ("status", "none_known"),
                ("visit", &v.to_string()),
                ("step", "finish"),
            ],
        )
        .await;
    assert_eq!(
        r.location.as_deref(),
        Some(format!("/visits/{v}/finish?msg=allergy_saved").as_str())
    );
    // A step that is not a visit step falls back to the patient page.
    let r = s
        .admin
        .post(
            &format!("/patients/{p}/allergies"),
            &[
                ("allergen", "Lateks"),
                ("visit", &v.to_string()),
                ("step", "nowhere"),
            ],
        )
        .await;
    assert!(r.location.unwrap().starts_with(&format!("/patients/{p}?")));
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    s.db.drop().await;
}

// --- Criterion 12: the event commits with the finalize ------------------------------------

#[tokio::test]
async fn the_outbox_event_is_written_in_the_finalize_transaction() {
    let mut s = setup().await;
    let admin = user(&s.db, s.admin_id).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    fill(&mut s, v).await;
    let h = head(&s, v).await;
    let mut tx = s.st.db.begin().await.unwrap();
    let out = lifecycle::finalize(
        &mut tx,
        Some(&admin),
        &ClientInfo::default(),
        &h,
        false,
        OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    assert_eq!(out, FinalizeOutcome::Finalized);
    tx.rollback().await.unwrap();
    assert!(head(&s, v).await.is_draft());
    assert!(outbox(&s, v).await.is_empty());
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    assert_eq!(outbox(&s, v).await, ["visit_finalized"]);
    s.db.drop().await;
}

// --- Late entry (D-042, D-084) and late files (D-083) -----------------------------------------

#[tokio::test]
async fn late_entry_records_the_real_visit_time() {
    let mut s = setup().await;
    let p = s.patients[0];
    let y = today_wib() - Duration::days(1);
    let at = format!(
        "{:04}-{:02}-{:02}T09:30",
        y.year(),
        u8::from(y.month()),
        y.day()
    );
    // A time in the future is refused.
    let t = today_wib() + Duration::days(1);
    let future = format!(
        "{:04}-{:02}-{:02}T09:30",
        t.year(),
        u8::from(t.month()),
        t.day()
    );
    let r = s
        .admin
        .post(
            &format!("/patients/{p}/visits"),
            &[
                ("insurance", "UMUM"),
                ("late_entry", "on"),
                ("late_at", &future),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = s
        .admin
        .post(
            &format!("/patients/{p}/visits"),
            &[
                ("insurance", "UMUM"),
                ("late_entry", "on"),
                ("late_at", &at),
            ],
        )
        .await;
    let v = id_after(&r.location.unwrap(), "/visits/");
    let (late, visit_at): (bool, OffsetDateTime) =
        sqlx::query_as("SELECT is_late_entry, visit_at FROM visit WHERE id = $1")
            .bind(v)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert!(late);
    let local = visit_at.to_offset(WIB);
    assert_eq!((local.date(), local.hour(), local.minute()), (y, 9, 30));
    let page = s.admin.get(&format!("/visits/{v}/anamnesis")).await;
    assert!(
        page.body
            .contains("<strong>Entri susulan.</strong> Waktu kunjungan sebenarnya:")
            || page
                .body
                .contains("<strong>Late entry.</strong> Actual visit time:")
    );
    s.db.drop().await;
}

#[tokio::test]
async fn a_file_can_be_added_to_a_finalized_visit() {
    let mut s = setup().await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    let boundary = "----m4lateboundary";
    let png: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\nlab_result\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"lab.png\"\r\nContent-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(png);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let csrf = s.admin.csrf.clone().unwrap();
    let ct = format!("multipart/form-data; boundary={boundary}");
    let r = s
        .admin
        .raw(
            "POST",
            &format!("/visits/{v}/attachments"),
            &[("content-type", &ct), ("x-csrf-token", &csrf)],
            body,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (n, audited): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM attachment WHERE visit_id = $1),
                (SELECT count(*) FROM audit_log WHERE entity_type = 'attachment' AND action = 'create')",
    )
    .bind(v)
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert_eq!((n, audited), (1, 1));
    // The assistant cannot.
    let r = s.asst.post(&format!("/visits/{v}/attachments"), &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    s.db.drop().await;
}

/// D-083: the drug list starts with the workbook's normalized pick list, active and with
/// nothing pre-filled for signa, quantity or KFA code.
#[tokio::test]
async fn drug_list_seeded_from_workbook() {
    let db = TestDb::migrated().await;
    let mut conn = db.owner.acquire().await.unwrap();
    let drugs = dentalicord::catalogue::drugs(&mut conn, true)
        .await
        .unwrap();
    assert_eq!(drugs.len(), 18);
    assert!(drugs.iter().all(|d| d.is_active
        && d.default_signa.is_none()
        && d.default_quantity.is_none()
        && d.kfa_code.is_none()));
    let names: Vec<String> = drugs
        .iter()
        .map(|d| format!("{} {}", d.name, d.strength))
        .collect();
    assert!(names.iter().any(|n| n == "Asam mefenamat 500 mg"));
    assert!(names.iter().any(|n| n == "Clindamycin 300 mg"));
    assert!(
        !names
            .iter()
            .any(|n| n.contains("Amoxilin") || n.contains("Clindamysin"))
    );
}

fn tiny_png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(40, 30, image::Rgb([200, 120, 40]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

async fn upload_scan(c: &mut Client, v: i64, csrf: bool) -> common::Resp {
    let boundary = "----dentalicordconsentscan";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\nother\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"ic.png\"\r\n\
         Content-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&tiny_png());
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let ct = format!("multipart/form-data; boundary={boundary}");
    let token = c.csrf.clone().unwrap();
    let mut headers = vec![("content-type", ct.as_str())];
    if csrf {
        headers.push(("x-csrf-token", token.as_str()));
    }
    c.raw("POST", &format!("/visits/{v}/consent/scan"), &headers, body)
        .await
}

/// The consent starts from the patient and the procedures' aftercare;
/// the signed form's scan is uploaded on the consent step, also after it is marked signed.
#[tokio::test]
async fn consent_prefill_signer_and_scan_on_the_consent_step() {
    let mut s = setup().await;
    let flagged = item(&mut s, "Odontektomi", "23.09", "1500000", true, false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    let flagged = flagged.to_string();
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/procedures"),
            &[
                ("price_item_id", flagged.as_str()),
                ("teeth", "38"),
                ("aftercare", "Gigit kapas 30 menit"),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=proc_added"));

    let page = s.admin.get(&format!("/visits/{v}/consent")).await;
    assert!(
        page.body.contains(">Gigit kapas 30 menit</textarea>"),
        "education"
    );
    let addr = r#"id="signer_address" name="signer_address" maxlength="500" value=""#;
    let at = page.body.find(addr).unwrap() + addr.len();
    assert_ne!(&page.body[at..=at], "\"", "address prefilled");
    assert!(page.body.contains(r#"data-relationship="Pasien sendiri""#));
    assert!(page.body.contains(r#"data-signer="other""#));

    // No consent saved yet: nothing to link the scan to.
    let r = upload_scan(&mut s.admin, v, true).await;
    assert!(
        r.location
            .as_deref()
            .unwrap()
            .ends_with("err=consent-error-none"),
        "{:?}",
        r.location
    );
    save_consent(&mut s, v, "agreed").await;
    sign(&mut s, v).await;
    // Without the CSRF header the upload is refused.
    let r = upload_scan(&mut s.admin, v, false).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // After signing, the scan is still accepted and linked.
    let r = upload_scan(&mut s.admin, v, true).await;
    assert!(r.location.unwrap().ends_with("msg=scan_saved"));
    let (scan, kind, visit): (i64, String, i64) = sqlx::query_as(
        "SELECT a.id, a.kind::text, a.visit_id FROM consent c
         JOIN attachment a ON a.id = c.scan_attachment_id",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert_eq!((kind.as_str(), visit), ("signed_document_scan", v));
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE entity_type = 'consent'
           AND changed_fields::text LIKE '%scan_attachment_id%'",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert_eq!(audited, 1);
    let page = s.admin.get(&format!("/visits/{v}/consent")).await;
    assert!(page.body.contains(&format!("Pindaian #{scan} terlampir")));
    // A finalized visit takes no new link.
    assert!(finalize(&mut s, v).await.ends_with("msg=locked"));
    let r = upload_scan(&mut s.admin, v, true).await;
    assert!(r.location.unwrap().ends_with("msg=finalized"));
    s.db.drop().await;
}

/// The first procedure starts from the diagnosed teeth; once one is recorded the field
/// starts empty again.
#[tokio::test]
async fn the_procedure_teeth_start_from_the_diagnoses() {
    let mut s = setup().await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    let page = s.admin.get(&format!("/visits/{v}/procedures")).await;
    assert!(
        page.body
            .contains(r#"<input id="proc_teeth" name="teeth" value="""#)
    );
    for (code, teeth) in [("K02.1", "36:O 46"), ("K02.9", "36:D 11")] {
        let r = s
            .admin
            .post(
                &format!("/visits/{v}/diagnoses"),
                &[("code", code), ("teeth", teeth)],
            )
            .await;
        assert!(r.location.unwrap().ends_with("msg=dx_added"), "{code}");
    }
    let page = s.admin.get(&format!("/visits/{v}/procedures")).await;
    assert!(
        page.body
            .contains(r#"<input id="proc_teeth" name="teeth" value="11 36:O 46""#),
        "{}",
        &page.body[page.body.find("proc_teeth").unwrap()..][..200]
    );
    assert!(page.body.contains("Diisi dari diagnosa (3.4)"));
    add_procedure(&mut s, v, None, "23.20").await;
    let page = s.admin.get(&format!("/visits/{v}/procedures")).await;
    assert!(
        page.body
            .contains(r#"<input id="proc_teeth" name="teeth" value="""#)
    );
    assert!(!page.body.contains("Diisi dari diagnosa (3.4)"));
    s.db.drop().await;
}

/// D-100: a procedure that needs consent marks step 3.5 on every step, and the finish
/// step's main button leads there instead of into a refusal.
#[tokio::test]
async fn a_missing_consent_is_marked_and_linked_before_finalizing() {
    let mut s = setup().await;
    let flagged = item(&mut s, "Odontektomi", "23.09", "1500000", true, false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    let finish = format!("/visits/{v}/finish");
    let page = s.admin.get(&finish).await.body;
    assert!(!page.contains(r#"class="needed""#));
    assert!(page.contains(r#"<button type="submit" form="finalize-form">"#));
    assert!(page.contains(r#"id="finalize-form" data-confirm="ask-finalize""#));

    add_procedure(&mut s, v, Some(flagged), "").await;
    let needed = format!(r#"href="/visits/{v}/consent" class="needed""#);
    for step in ["anamnesis", "procedures", "fee", "finish"] {
        let page = s.admin.get(&format!("/visits/{v}/{step}")).await.body;
        assert_eq!(page.matches(r#"class="needed""#).count(), 1, "{step}");
        assert!(page.contains(&needed), "{step}");
    }
    let page = s.admin.get(&finish).await.body;
    assert!(page.contains(&format!(
        r#"<a class="button" href="/visits/{v}/consent">Buka 3.5 Persetujuan tindakan</a>"#
    )));
    assert!(!page.contains(r#"<button type="submit" form="finalize-form">"#));
    s.db.drop().await;
}

/// A mistake on 3.6 or 3.7 shows the form again with everything typed (422), instead of
/// an empty form.
#[tokio::test]
async fn a_refused_procedure_or_drug_keeps_what_was_typed() {
    let mut s = setup().await;
    let i = item(&mut s, "Tambal gigi", "23.09", "275000", false, false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/procedures"),
            &[
                ("price_item_id", &i.to_string()),
                ("teeth", "99"),
                ("quantity", "2"),
                ("note", "catatan uji"),
                ("aftercare", "Gigit kapas"),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    for want in [
        "Nomor gigi tidak valid.".to_owned(),
        format!(r#"<option value="{i}" selected>"#),
        r#"name="teeth" value="99""#.to_owned(),
        r#"name="quantity" inputmode="numeric" value="2""#.to_owned(),
        r#"value="catatan uji""#.to_owned(),
        ">Gigit kapas</textarea>".to_owned(),
    ] {
        assert!(r.body.contains(&want), "{want}");
    }
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/prescription"),
            &[
                ("drug_name", "Parasetamol"),
                ("strength", "500 mg"),
                ("dosage_form", "tablet"),
                ("quantity", "10"),
                ("dispensing", "in_house"),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "no directions");
    for want in [
        r#"name="drug_name" maxlength="200" value="Parasetamol""#,
        r#"name="strength" maxlength="100" value="500 mg""#,
        r#"name="quantity" inputmode="numeric" value="10""#,
        r#"name="dispensing" value="in_house" checked"#,
    ] {
        assert!(r.body.contains(want), "{want}");
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM visit_procedure")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(n, 0);
    s.db.drop().await;
}
