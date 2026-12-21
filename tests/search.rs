//! M5c acceptance criteria: global search over pages, patients, visits, documents,
//! invoices, users, settings lists, ICD codes and the audit log; role filtering;
//! paging; audit without the query text. Synthetic data only.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Client, TestDb, add_regions, add_user, admin_client, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role};
use dentalicord::patients::identity::{IdentityForm, Insurance, today_wib};
use dentalicord::queue::{self, Action, AddOutcome, Channel};
use dentalicord::refdata::{Kind, load};
use dentalicord::search::PAGES;
use dentalicord::web::{Access, AppState};

const PW: &str = "kopi susu di teras";

struct Setup {
    db: TestDb,
    st: AppState,
    admin: Client,
    admin_id: i64,
    asst: Client,
    patients: Vec<(i64, IdentityForm)>,
}

async fn setup() -> Setup {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let mut tx = db.owner.begin().await.unwrap();
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/icd10-sample.xml");
    load(&mut tx, Kind::Icd10, Some(&fixture), "test")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let st = state(&db);
    let (admin, admin_id) = admin_client(&db, &st, "drg.ayu", PW).await;
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut asst = Client::new(st.clone());
    asst.login("sari", PW).await;
    let sari = user(&db, sari).await;
    let mut patients = vec![];
    for p in &dentalicord::dev::synth::generate(3, 0, 23)
        .unwrap()
        .patients
    {
        let form = form_from(p);
        let i = form.validate(today_wib()).unwrap();
        let mut tx = st.db.begin().await.unwrap();
        let (id, _) =
            dentalicord::patients::create(&mut tx, &st.keys, &sari, &ClientInfo::default(), &i)
                .await
                .unwrap();
        tx.commit().await.unwrap();
        patients.push((id, form));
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

/// Queues the patient and starts treatment as Admin; returns the visit number.
async fn start_visit(s: &mut Setup, patient: i64) -> i64 {
    common::allergies_asked(&s.db, patient).await;
    let admin = user(&s.db, s.admin_id).await;
    let cl = ClientInfo::default();
    let mut tx = s.st.db.begin().await.unwrap();
    let AddOutcome::Added { id, .. } = queue::add(
        &mut tx,
        &admin,
        &cl,
        today_wib(),
        patient,
        Channel::Offline,
        Insurance::Umum,
    )
    .await
    .unwrap() else {
        panic!("not queued")
    };
    queue::act(&mut tx, &admin, &cl, id, Action::Call)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    s.admin.get("/queue").await;
    let r = s
        .admin
        .post(&format!("/queue/{id}"), &[("action", "start")])
        .await;
    assert!(r.location.unwrap().starts_with("/visits/"));
    sqlx::query_scalar("SELECT visit_no FROM visit WHERE patient_id = $1")
        .bind(patient)
        .fetch_one(&s.db.owner)
        .await
        .unwrap()
}

async fn search(c: &mut Client, q: &str, scope: &str, page: &str) -> common::Resp {
    c.get("/search").await;
    c.post("/search", &[("q", q), ("scope", scope), ("page", page)])
        .await
}

async fn audit_rows(
    db: &TestDb,
) -> Vec<(
    String,
    Option<String>,
    Option<serde_json::Value>,
    Option<i64>,
    Option<String>,
)> {
    sqlx::query_as(
        "SELECT entity_type, reason, changed_fields, patient_id, ip FROM audit_log
         WHERE action = 'search' ORDER BY id",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap()
}

#[tokio::test]
async fn needs_a_session() {
    let db = TestDb::migrated().await;
    let mut c = Client::new(state(&db));
    assert!(c.get("/search").await.redirects_to("/login"));
    // Without a session a POST is refused (login CSRF), never searched.
    let r = c.request("POST", "/search", Some("q=siti".into())).await;
    assert!(
        r.redirects_to("/login") || r.status == StatusCode::FORBIDDEN,
        "{:?}",
        r.status
    );
    db.drop().await;
}

#[tokio::test]
async fn every_searchable_page_is_a_get_route_with_the_same_access() {
    let routes = dentalicord::web::routes();
    for p in PAGES {
        let r = routes
            .iter()
            .find(|r| r.method == Method::GET && r.path == p.href)
            .unwrap_or_else(|| panic!("{} is not a GET route", p.href));
        // Pages for everyone may also be open during a login step (own password).
        let ok = if p.admin {
            r.access == Access::Admin
        } else {
            matches!(
                r.access,
                Access::User | Access::ChangePassword | Access::Enrol
            )
        };
        assert!(ok, "{}: {:?}", p.href, r.access);
    }
}

#[tokio::test]
async fn patients_by_name_number_and_full_identifier_with_audit_but_no_query_text() {
    let mut s = setup().await;
    let (pid, form) = s.patients[0].clone();
    let patient_no: String = sqlx::query_scalar("SELECT patient_no FROM patient WHERE id = $1")
        .bind(pid)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    let first_name = form.full_name.split_whitespace().next().unwrap().to_owned();

    // Assistant: name fragment finds the patient.
    let r = search(&mut s.asst, &first_name, "", "").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains(&format!("/patients/{pid}")), "name search");
    // Patient number.
    let r = search(&mut s.asst, &patient_no, "", "").await;
    assert!(
        r.body.contains(&format!("/patients/{pid}")),
        "number search"
    );
    // Full NIK through the blind index; a part of it finds nothing.
    let r = search(&mut s.asst, &form.nik, "", "").await;
    assert!(r.body.contains(&format!("/patients/{pid}")), "NIK search");
    let r = search(&mut s.asst, &form.nik[..10], "patients", "").await;
    assert!(
        !r.body.contains(&format!("/patients/{pid}\"")),
        "partial NIK must not match"
    );

    // Audit: a `search` row per search plus one per patient shown; never the query.
    let rows = audit_rows(&s.db).await;
    assert!(rows.iter().any(|r| r.0 == "search"));
    assert!(rows.iter().any(|r| r.0 == "patient" && r.3 == Some(pid)));
    let kinds: Vec<_> = rows
        .iter()
        .filter(|r| r.0 == "search")
        .map(|r| r.2.clone().unwrap())
        .collect();
    assert!(kinds.contains(&serde_json::json!(["nik"])));
    assert!(kinds.contains(&serde_json::json!(["text"])));
    let all: String = sqlx::query_scalar(
        "SELECT coalesce(string_agg(coalesce(reason, '') || coalesce(changed_fields::text, '') || coalesce(entity_type, ''), ' '), '')
         FROM audit_log",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert!(!all.contains(&form.nik), "NIK in the audit log");
    assert!(!all.contains(&first_name), "query text in the audit log");
    s.db.drop().await;
}

#[tokio::test]
async fn assistant_sees_pages_and_patients_only() {
    let mut s = setup().await;
    // An Admin page is not offered to an Assistant…
    let r = search(&mut s.asst, "katalog", "", "").await;
    assert!(!r.body.contains("href=\"/settings/catalogue\""));
    // …while their own pages are, in either language.
    let r = search(&mut s.asst, "password", "", "").await;
    assert!(r.body.contains("href=\"/account/password\""));
    // Admin-only groups never run: asking for one falls back to the overview.
    let r = search(&mut s.asst, "drg", "users", "").await;
    assert!(!r.body.contains("Test drg.ayu"), "user list leaked");
    let r = search(&mut s.asst, "masuk", "audit", "").await;
    assert!(!r.body.contains("/audit?before="), "audit log leaked");
    // No filter chip for Admin groups.
    assert!(!r.body.contains("value=\"audit\""));
    // Admin gets them.
    let r = search(&mut s.admin, "drg", "users", "").await;
    assert!(r.body.contains("Test drg.ayu"));
    let r = search(&mut s.admin, "masuk", "audit", "").await;
    assert!(r.body.contains("/audit?before="));
    s.db.drop().await;
}

#[tokio::test]
async fn admin_finds_visits_documents_invoices_settings_and_codes() {
    let mut s = setup().await;
    let pid = s.patients[1].0;
    // Realistic visit numbers (the seed and the workbook are past 30,000).
    sqlx::query("SELECT setval('visit_no_seq', 30000)")
        .execute(&s.db.owner)
        .await
        .unwrap();
    let visit_no = start_visit(&mut s, pid).await;
    let r = search(&mut s.admin, &visit_no.to_string(), "", "").await;
    assert!(
        r.body.contains(&format!("{visit_no}")) && r.body.contains("/visits/"),
        "visit"
    );

    // A numbered invoice and a sick-leave document, written directly (synthetic).
    sqlx::query(
        "INSERT INTO invoice (number, patient_id, status, issued_at, issued_by)
         VALUES ('NOTA/2026/00007', $1, 'issued', now(), $2)",
    )
    .bind(pid)
    .bind(s.admin_id)
    .execute(&s.db.owner)
    .await
    .unwrap();
    let doc: i64 = sqlx::query_scalar(
        "INSERT INTO document (type, number, year, seq, patient_id, snapshot, content_hash,
                               pdf_storage_key, issued_by)
         VALUES ('surat_sakit', 'SKS/2026/00012', 2026, 12, $1, '{}', repeat('a', 64),
                 repeat('b', 64), $2)
         RETURNING id",
    )
    .bind(pid)
    .bind(s.admin_id)
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    // Short form of the number is written out.
    let r = search(&mut s.admin, "sks/2026/12", "", "").await;
    assert!(
        r.body.contains(&format!("/documents/{doc}/pdf")),
        "document"
    );
    let r = search(&mut s.admin, "nota/2026/7", "", "").await;
    assert!(r.body.contains("NOTA/2026/00007"), "invoice");
    assert!(r.body.contains(&format!("/patients/{pid}/billing")));

    // Settings lists (the drug list is seeded by the migrations).
    let r = search(&mut s.admin, "amoxicillin", "", "").await;
    assert!(r.body.contains("/settings/drugs/"), "drug");
    // ICD-10 code from the sample.
    let r = search(&mut s.admin, "K02", "icd10", "").await;
    assert!(r.body.contains("/settings/codes?set=icd10"), "icd10");

    // Every patient shown is audited.
    let shown: Vec<Option<i64>> = sqlx::query_scalar(
        "SELECT patient_id FROM audit_log WHERE action = 'search' AND entity_type = 'patient'",
    )
    .fetch_all(&s.db.owner)
    .await
    .unwrap();
    assert!(shown.contains(&Some(pid)));
    s.db.drop().await;
}

#[tokio::test]
async fn one_group_pages_through_results() {
    let mut s = setup().await;
    for i in 0..23 {
        add_user(&s.db, &format!("staf.{i:02}"), Role::Assistant, PW, false).await;
    }
    let r = search(&mut s.admin, "staf.", "users", "1").await;
    assert_eq!(r.body.matches("class=\"gs-item\"").count(), 20);
    assert!(r.body.contains("name=\"page\" value=\"2\""), "next page");
    assert!(
        !r.body.contains("name=\"page\" value=\"0\""),
        "no previous page"
    );
    let r = search(&mut s.admin, "staf.", "users", "2").await;
    assert_eq!(r.body.matches("class=\"gs-item\"").count(), 3);
    assert!(
        r.body.contains("name=\"page\" value=\"1\""),
        "previous page"
    );
    assert!(!r.body.contains("name=\"page\" value=\"3\""));
    // Overview: at most 5 per group with "see all".
    let r = search(&mut s.admin, "staf.", "", "").await;
    assert_eq!(r.body.matches("class=\"gs-item\"").count(), 5);
    assert!(r.body.contains("value=\"users\" class=\"secondary small\""));
    s.db.drop().await;
}

#[tokio::test]
async fn suggestions_and_short_queries() {
    let mut s = setup().await;
    s.asst.get("/").await;
    let before = audit_rows(&s.db).await.len();
    // One character: nothing searched, nothing audited.
    let r = s.asst.post("/search/suggest", &[("q", "s")]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.trim().is_empty());
    let r = search(&mut s.asst, "s", "", "").await;
    assert!(
        r.body.contains("paling sedikit 2 karakter"),
        "too-short hint"
    );
    assert_eq!(audit_rows(&s.db).await.len(), before);
    // A real query: at most 3 lines per group and the "show all" button.
    let name = s.patients[2]
        .1
        .full_name
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    s.asst.get("/").await;
    let r = s.asst.post("/search/suggest", &[("q", &name)]).await;
    assert!(r.body.matches("class=\"gs-item\"").count() <= 6);
    assert!(r.body.contains(&format!("/patients/{}", s.patients[2].0)));
    assert!(r.body.contains("type=\"submit\""));
    assert!(audit_rows(&s.db).await.len() > before);
    // The box is on every page with a sidebar.
    assert!(s.asst.get("/").await.body.contains("id=\"gs-q\""));
    s.db.drop().await;
}
