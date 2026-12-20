//! M5 acceptance criteria (printing) and D-087. Synthetic data only.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::time::Instant;

use axum::http::StatusCode;
use common::{Client, TestDb, add_regions, add_user, admin_client, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role, User};
use dentalicord::billing;
use dentalicord::documents::{self, Document, Outcome, SickLeaveForm};
use dentalicord::patients::identity::today_wib;
use dentalicord::pdf;
use dentalicord::refdata::{Kind, load};
use dentalicord::visits::{self, VisitHead};
use dentalicord::web::AppState;
use time::{Date, Month};

const PW: &str = "kopi susu di teras";

struct Setup {
    db: TestDb,
    st: AppState,
    admin: Client,
    admin_user: User,
    asst: Client,
    sari: User,
}

async fn setup() -> Setup {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let mut tx = db.owner.begin().await.unwrap();
    let icd9 = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/icd9cm-sample.txt");
    load(&mut tx, Kind::Icd9cm, Some(&icd9), "test")
        .await
        .unwrap();
    load(&mut tx, Kind::Odontogram, None, "test").await.unwrap();
    tx.commit().await.unwrap();
    let st = state(&db);
    let (admin, admin_id) = admin_client(&db, &st, "drg.ayu", PW).await;
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut asst = Client::new(st.clone());
    asst.login("sari", PW).await;
    let s = Setup {
        admin_user: user(&db, admin_id).await,
        sari: user(&db, sari).await,
        db,
        st,
        admin,
        asst,
    };
    letterhead(&s, true).await;
    s
}

/// Letterhead values (synthetic) with the office block on or off.
async fn letterhead(s: &Setup, office: bool) {
    let mut conn = s.st.db.acquire().await.unwrap();
    let cur = dentalicord::settings::get(&mut conn).await.unwrap();
    let mut f = cur.form.clone();
    f.dentist_name = "drg. Ayu Contoh".into();
    f.sip_number = "SIP/UJI/0001".into();
    f.office_name = "Puskesmas Uji Sejahtera".into();
    f.office_address = "Jl. Kantor 1".into();
    f.office_city = "Kabupaten Uji".into();
    f.office_phone = "0341-000000".into();
    f.practice_address = "Jl. Praktek 2".into();
    f.practice_city = "Kota Uji".into();
    f.practice_mobile_phone = "0812-0000-0001".into();
    f.email = "praktek@example.invalid".into();
    f.show_office_block = office.then(|| "on".to_owned());
    dentalicord::settings::save(&mut conn, &s.admin_user, &ClientInfo::default(), &f)
        .await
        .unwrap();
}

/// A synthetic patient; `dob` overrides the generated date of birth.
async fn patient(s: &Setup, seed: u64, dob: Option<Date>) -> i64 {
    let p = &dentalicord::dev::synth::generate(1, 0, seed)
        .unwrap()
        .patients[0];
    let mut f = form_from(p);
    if let Some(d) = dob {
        f.dob = d.to_string();
        f.dob_is_estimated = None;
    }
    let i = f.validate(today_wib()).unwrap();
    let mut tx = s.st.db.begin().await.unwrap();
    let (id, _) =
        dentalicord::patients::create(&mut tx, &s.st.keys, &s.sari, &ClientInfo::default(), &i)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    id
}

fn id_after(loc: &str, prefix: &str) -> i64 {
    loc.trim_start_matches(prefix)
        .split(['/', '?'])
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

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

async fn head(s: &Setup, visit: i64) -> VisitHead {
    let mut conn = s.st.db.acquire().await.unwrap();
    visits::head(&mut conn, visit).await.unwrap().unwrap()
}

async fn item(s: &mut Setup, name: &str, code: &str, price: &str, bpjs: bool) -> i64 {
    let mut f = vec![
        ("name", name),
        ("default_code", code),
        ("suggested_price", price),
        ("is_active", "on"),
    ];
    if bpjs {
        f.push(("bpjs_covered", "on"));
    }
    let r = s.admin.post("/settings/catalogue", &f).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    id_after(&r.location.unwrap(), "/settings/catalogue/")
}

async fn procedure(s: &mut Setup, visit: i64, item: i64) {
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/procedures"),
            &[
                ("price_item_id", item.to_string().as_str()),
                ("teeth", "46"),
                ("aftercare", "Jangan makan selama 1 jam."),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=proc_added"));
}

/// Creates and issues the visit's invoice; returns its id.
async fn issued_invoice(s: &mut Setup, visit: i64) -> i64 {
    let r = s.admin.post(&format!("/visits/{visit}/invoice"), &[]).await;
    assert!(r.location.unwrap().ends_with("msg=inv_saved"));
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM invoice WHERE visit_id = $1 AND status <> 'void'")
            .bind(visit)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    let r = s
        .admin
        .post(&format!("/invoices/{id}"), &[("action", "issue")])
        .await;
    assert!(r.location.unwrap().ends_with("msg=inv_issued"));
    id
}

async fn rx_line(s: &mut Setup, visit: i64, drug: &str, qty: &str) {
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/prescription"),
            &[
                ("drug_name", drug),
                ("strength", "500 mg"),
                ("dosage_form", "tablet"),
                ("quantity", qty),
                ("signa", "3 dd I"),
                ("dispensing", "in_house"),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=rx_added"), "{}", r.body);
}

/// Posts a print form; returns the document id from the redirect to its PDF.
async fn print(s: &mut Setup, path: &str, fields: &[(&str, &str)]) -> i64 {
    let r = s.admin.post(path, fields).await;
    let loc = r.location.unwrap_or_default();
    assert!(loc.starts_with("/documents/"), "{path}: {loc} {}", r.body);
    id_after(&loc, "/documents/")
}

async fn doc(s: &Setup, id: i64) -> Document {
    let mut conn = s.st.db.acquire().await.unwrap();
    documents::get(&mut conn, id).await.unwrap().unwrap()
}

async fn pdf_bytes(s: &mut Setup, id: i64) -> Vec<u8> {
    let r = s.admin.get(&format!("/documents/{id}/pdf")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.content_type.as_deref(), Some("application/pdf"));
    assert!(r.bytes.starts_with(b"%PDF"));
    r.bytes
}

/// Lays the stored snapshot out again (as stored, so this is what was printed) and returns
/// the text of each page; also checks A4 and the printable area (criterion 1).
fn texts(d: &Document, void: bool) -> Vec<Vec<String>> {
    let input = pdf::Input {
        template: d.doc_type.code(),
        snapshot: &d.snapshot,
        logo: None,
        void,
    };
    let laid = pdf::layout(&input).unwrap();
    let report = pdf::check_layout(&laid);
    for (w, h) in &report.sizes {
        assert!((w - pdf::A4_WIDTH_PT).abs() < 0.5 && (h - pdf::A4_HEIGHT_PT).abs() < 0.5);
    }
    let outside: Vec<_> = report
        .outside
        .into_iter()
        .filter(|(_, t)| t != "BATAL")
        .collect();
    assert!(outside.is_empty(), "{:?}: {outside:?}", d.doc_type);
    pdf::texts(&laid)
}

fn joined(pages: &[Vec<String>]) -> String {
    pages
        .iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

async fn count(s: &Setup, sql: &'static str, id: i64) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(&s.db.owner)
        .await
        .unwrap()
}

// --- Criteria 2, 4, 9, 11 -----------------------------------------------------------------

#[tokio::test]
async fn letterhead_reprint_age_and_print_audit() {
    let mut s = setup().await;
    // Born 20-12-2000: 25 on 18-12-2026, 26 from 20-12-2026 (criterion 9).
    let dob = Date::from_calendar_date(2000, Month::December, 20).unwrap();
    let p = patient(&s, 11, Some(dob)).await;
    let v = start(&mut s, p, "UMUM").await;
    rx_line(&mut s, v, "Amoxicillin", "15").await;

    let id = print(&mut s, &format!("/visits/{v}/print/resep"), &[]).await;
    let d = doc(&s, id).await;
    let year = today_wib().year();
    assert_eq!(
        d.number.as_deref(),
        Some(format!("RX/{year}/00001").as_str())
    );
    let text = joined(&texts(&d, false));
    // Criterion 2: dentist, SIP, office and practice blocks from settings.
    for want in [
        "drg. Ayu Contoh",
        "SIP/UJI/0001",
        "KANTOR",
        "Puskesmas Uji Sejahtera",
        "PRAKTEK",
        "Jl. Praktek 2",
        "0812-0000-0001",
    ] {
        assert!(text.contains(want), "missing {want}: {text}");
    }
    // Criterion 6 (part): quantity 15 prints as XV; D-085 in-house line.
    assert!(text.contains("no. XV"), "{text}");
    assert!(text.contains("Obat diberikan di praktik"));

    // Criterion 11: opening the PDF writes a print entry.
    let first = pdf_bytes(&mut s, id).await;
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM audit_log WHERE action = 'print' AND entity_type = 'document' AND entity_id = $1",
            id
        )
        .await,
        1
    );

    // Criterion 4: the patient's name changes; the reprint is byte-identical.
    {
        let pv: (i64, String) = sqlx::query_as(
            "SELECT v.id, v.full_name FROM patient p JOIN patient_version v ON v.id = p.current_version_id WHERE p.id = $1",
        )
        .bind(p)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
        let src = &dentalicord::dev::synth::generate(1, 0, 11)
            .unwrap()
            .patients[0];
        let mut f = form_from(src);
        f.dob = dob.to_string();
        f.full_name = "Nama Baru Sekali".into();
        let i = f.validate(today_wib()).unwrap();
        let mut tx = s.st.db.begin().await.unwrap();
        let out = dentalicord::patients::edit(
            &mut tx,
            &s.st.keys,
            &s.admin_user,
            &ClientInfo::default(),
            p,
            dentalicord::patients::Edit {
                kind: dentalicord::patients::EditKind::Update,
                reason: None,
                base_version_id: pv.0,
                identity: &i,
                self_approve: false,
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(out, dentalicord::patients::EditOutcome::Saved { .. }),
            "{out:?}"
        );
        tx.commit().await.unwrap();
        assert_ne!(pv.1, "Nama Baru Sekali");
    }
    let again = print(&mut s, &format!("/visits/{v}/print/resep"), &[]).await;
    assert_eq!(again, id, "unchanged prescription: same document");
    assert_eq!(pdf_bytes(&mut s, id).await, first, "byte-identical reprint");
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM audit_log WHERE action = 'print' AND entity_type = 'document' AND entity_id = $1",
            id
        )
        .await,
        2
    );

    // Criterion 9: age at the issue date (time-mocked through the issue date).
    let h = head(&s, v).await;
    let mut ages = vec![];
    for day in [18, 20] {
        let on = Date::from_calendar_date(2026, Month::December, day).unwrap();
        let mut tx = s.st.db.begin().await.unwrap();
        let out = documents::issue_sick_leave(
            &mut tx,
            &s.st.files,
            &s.admin_user,
            &ClientInfo::default(),
            &h,
            &SickLeaveForm {
                purpose: "work".into(),
                start_date: String::new(),
                days: "1".into(),
            },
            on,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let Outcome::Done(id) = out else {
            panic!("{out:?}")
        };
        let d = doc(&s, id).await;
        assert!(
            d.snapshot["patient"]["name"]
                .as_str()
                .unwrap()
                .contains("Nama Baru Sekali")
        );
        ages.push(d.snapshot["patient"]["age"].as_str().unwrap().to_owned());
    }
    assert_eq!(ages, ["25 Thn.", "26 Thn."]);

    // Criterion 2: with the office block off, it is not printed.
    letterhead(&s, false).await;
    let id = print(
        &mut s,
        &format!("/visits/{v}/sick-leave"),
        &[("purpose", "work"), ("days", "1")],
    )
    .await;
    let text = joined(&texts(&doc(&s, id).await, false));
    assert!(
        !text.contains("KANTOR") && !text.contains("Puskesmas Uji Sejahtera"),
        "{text}"
    );
    assert!(text.contains("PRAKTEK") && text.contains("drg. Ayu Contoh"));
    s.db.drop().await;
}

// --- Criterion 3 --------------------------------------------------------------------------

#[tokio::test]
async fn nota_numbers_are_gapless_under_concurrency_and_restart_each_year() {
    let mut s = setup().await;
    let it = item(&mut s, "Tumpatan komposit", "23.20", "250000", false).await;
    let mut invoices = vec![];
    for seed in 0..22 {
        let p = patient(&s, 100 + seed, None).await;
        let v = start(&mut s, p, "UMUM").await;
        procedure(&mut s, v, it).await;
        let r = s.admin.post(&format!("/visits/{v}/invoice"), &[]).await;
        assert!(r.location.unwrap().ends_with("msg=inv_saved"));
        let id: i64 = sqlx::query_scalar("SELECT id FROM invoice WHERE visit_id = $1")
            .bind(v)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
        invoices.push(id);
    }
    let on = |m, d| Date::from_calendar_date(2026, m, d).unwrap();
    let (st0, admin0) = (s.st.clone(), s.admin_user.clone());
    let issue = |id: i64, day: Date| {
        let st = st0.clone();
        let admin = admin0.clone();
        async move {
            let mut tx = st.db.begin().await.unwrap();
            let out = billing::issue(&mut tx, &admin, &ClientInfo::default(), id, day)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            out
        }
    };
    // The first two, one after the other.
    issue(invoices[0], on(Month::December, 18)).await;
    issue(invoices[1], on(Month::December, 18)).await;
    // Twenty at once.
    let tasks: Vec<_> = invoices[2..22]
        .iter()
        .map(|id| tokio::spawn(issue(*id, on(Month::December, 31))))
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    let mut numbers = vec![];
    for id in &invoices {
        let mut conn = s.st.db.acquire().await.unwrap();
        numbers.push(
            billing::invoice(&mut conn, *id)
                .await
                .unwrap()
                .unwrap()
                .number
                .unwrap(),
        );
    }
    assert_eq!(numbers[0], "NOTA/2026/00001");
    assert_eq!(numbers[1], "NOTA/2026/00002");
    let mut sorted = numbers.clone();
    sorted.sort();
    let expected: Vec<String> = (1..=22).map(|n| format!("NOTA/2026/{n:05}")).collect();
    assert_eq!(sorted, expected, "22 distinct, gapless numbers");

    // 1 January: the sequence restarts.
    let p = patient(&s, 500, None).await;
    let v = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v, it).await;
    s.admin.post(&format!("/visits/{v}/invoice"), &[]).await;
    let id: i64 = sqlx::query_scalar("SELECT id FROM invoice WHERE visit_id = $1")
        .bind(v)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    issue(
        id,
        Date::from_calendar_date(2027, Month::January, 1).unwrap(),
    )
    .await;
    let mut conn = s.st.db.acquire().await.unwrap();
    let n = billing::invoice(&mut conn, id)
        .await
        .unwrap()
        .unwrap()
        .number
        .unwrap();
    assert_eq!(n, "NOTA/2027/00001");
    drop(conn);

    // The other types restart too (sequence per type per year, D-035).
    let h = head(&s, v).await;
    let mut nums = vec![];
    for day in [
        Date::from_calendar_date(2026, Month::December, 31).unwrap(),
        Date::from_calendar_date(2027, Month::January, 1).unwrap(),
    ] {
        let mut tx = s.st.db.begin().await.unwrap();
        let h2 = VisitHead {
            visit_at: time::OffsetDateTime::new_utc(
                Date::from_calendar_date(2026, Month::December, 30).unwrap(),
                time::Time::MIDNIGHT,
            ),
            ..h.clone()
        };
        let Outcome::Done(id) = documents::issue_sick_leave(
            &mut tx,
            &s.st.files,
            &s.admin_user,
            &ClientInfo::default(),
            &h2,
            &SickLeaveForm {
                purpose: "school".into(),
                start_date: "2026-12-31".into(),
                days: "1".into(),
            },
            day,
        )
        .await
        .unwrap() else {
            panic!()
        };
        tx.commit().await.unwrap();
        nums.push(doc(&s, id).await.number.unwrap());
    }
    assert_eq!(nums, ["SKS/2026/00001", "SKS/2027/00001"]);
    s.db.drop().await;
}

// --- Criteria 5, 7 and the nota update (D-087) -----------------------------------------------

#[tokio::test]
async fn nota_bpjs_lines_update_and_void_with_the_invoice() {
    let mut s = setup().await;
    let covered = item(&mut s, "Pencabutan gigi", "23.01", "150000", true).await;
    let paid = item(&mut s, "Tumpatan komposit", "23.20", "250000", false).await;
    let p = patient(&s, 21, None).await;
    let v = start(&mut s, p, "BPJS").await;
    procedure(&mut s, v, covered).await;
    procedure(&mut s, v, paid).await;
    let inv = issued_invoice(&mut s, v).await;

    let id = print(&mut s, &format!("/invoices/{inv}/nota"), &[]).await;
    let d = doc(&s, id).await;
    let number = d.number.clone().unwrap();
    assert!(number.starts_with("NOTA/"));
    let text = joined(&texts(&d, false));
    // Criterion 7.
    assert!(text.contains("ditanggung BPJS"), "{text}");
    assert!(text.contains("Rp 250.000"));
    assert!(
        text.contains("Jangan makan selama 1 jam."),
        "aftercare (D-021)"
    );
    assert!(text.contains("Semoga Sehat Selalu"));
    let original = pdf_bytes(&mut s, id).await;

    // A payment makes the printed nota out of date; printing without update returns it.
    let r = s
        .admin
        .post(
            &format!("/invoices/{inv}"),
            &[("action", "pay"), ("amount", "100000"), ("method", "cash")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=paid"));
    let page = s.admin.get(&format!("/visits/{v}/fee")).await.body;
    assert!(
        page.contains("berubah sejak nota dicetak") || page.contains("changed since the receipt")
    );
    assert_eq!(
        print(&mut s, &format!("/invoices/{inv}/nota"), &[]).await,
        id
    );
    let updated = print(&mut s, &format!("/invoices/{inv}/nota"), &[("update", "1")]).await;
    assert_ne!(updated, id);
    let u = doc(&s, updated).await;
    assert_eq!(u.number.as_deref(), Some(number.as_str()), "same number");
    assert!(joined(&texts(&u, false)).contains("Rp 100.000"));
    assert!(doc(&s, id).await.replaced_at.is_some());
    assert_eq!(
        pdf_bytes(&mut s, id).await,
        original,
        "the earlier copy stays"
    );

    // A nota cannot be voided on its own.
    let r = s
        .admin
        .post(
            &format!("/documents/{updated}/void"),
            &[("reason", "salah")],
        )
        .await;
    assert!(r.location.unwrap().contains("err=doc-error-void-nota"));

    // Criterion 5: voiding the invoice voids the nota; number kept; BATAL copy; original
    // still there.
    let r = s
        .admin
        .post(
            &format!("/invoices/{inv}"),
            &[("action", "void"), ("reason", "Salah input")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=inv_void"));
    let u = doc(&s, updated).await;
    assert!(u.is_void());
    assert_eq!(u.number.as_deref(), Some(number.as_str()));
    let r = s.admin.get(&format!("/documents/{updated}/void.pdf")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.bytes.starts_with(b"%PDF"));
    let batal = r.bytes;
    assert!(joined(&texts(&u, true)).contains("BATAL"));
    assert!(!joined(&texts(&u, false)).contains("BATAL"));
    // The BATAL copy is stored once: the second request gives the same bytes.
    assert_eq!(
        s.admin
            .get(&format!("/documents/{updated}/void.pdf"))
            .await
            .bytes,
        batal
    );
    let orig = pdf_bytes(&mut s, updated).await;
    assert_ne!(orig, batal);
    // Printing a void invoice is refused.
    let r = s.admin.post(&format!("/invoices/{inv}/nota"), &[]).await;
    assert!(r.location.unwrap().contains("err=doc-error-nota-status"));
    s.db.drop().await;
}

// --- Criterion 6 and auto-void (D-087) ------------------------------------------------------

#[tokio::test]
async fn resep_continues_on_page_two_and_changes_void_the_printed_copy() {
    let mut s = setup().await;
    let p = patient(&s, 31, None).await;
    let v = start(&mut s, p, "UMUM").await;
    for i in 1..=20 {
        rx_line(&mut s, v, &format!("Obat Uji {i}"), "15").await;
    }
    let id = print(&mut s, &format!("/visits/{v}/print/resep"), &[]).await;
    let d = doc(&s, id).await;
    let pages = texts(&d, false);
    assert_eq!(pages.len(), 2, "20 lines continue on page 2");
    let all = joined(&pages);
    for i in 1..=20 {
        assert_eq!(
            all.matches(&format!("Obat Uji {i} tab")).count(),
            1,
            "line {i}"
        );
    }
    assert!(joined(&pages[1..]).contains("Obat Uji 20 tab"));
    assert_eq!(all.matches("no. XV").count(), 20);

    // Removing a line voids the printed resep (content changed after printing).
    let lid: i64 = sqlx::query_scalar(
        "SELECT i.id FROM prescription_item i JOIN visit_revision r ON r.id = i.revision_id WHERE r.visit_id = $1 ORDER BY i.line_no DESC LIMIT 1",
    )
    .bind(v)
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/prescription/{lid}"),
            &[("action", "remove")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=rx_removed"));
    let old = doc(&s, id).await;
    assert!(old.is_void() && old.void_auto);
    let new = print(&mut s, &format!("/visits/{v}/print/resep"), &[]).await;
    let n = doc(&s, new).await;
    assert_ne!(n.number, old.number, "a new number");
    assert_eq!(texts(&n, false).len(), 2);

    // A manual void needs a reason; the original stays retrievable.
    let r = s
        .admin
        .post(&format!("/documents/{new}/void"), &[("reason", " ")])
        .await;
    assert!(r.location.unwrap().contains("err=doc-error-reason"));
    let r = s
        .admin
        .post(
            &format!("/documents/{new}/void"),
            &[("reason", "Dicetak ganda"), ("back", "revisions")],
        )
        .await;
    // Back to the page the void was made from, with its message.
    let to = format!("/visits/{v}/revisions?msg=doc_void#documents");
    assert_eq!(r.location.as_deref(), Some(to.as_str()));
    let page = s.admin.get(to.trim_end_matches("#documents")).await;
    assert!(page.body.contains("Dokumen dibatalkan."));
    assert!(doc(&s, new).await.is_void());
    assert!(pdf_bytes(&mut s, new).await.starts_with(b"%PDF"));
    s.db.drop().await;
}

// --- Criterion 8 ----------------------------------------------------------------------------

#[tokio::test]
async fn sick_leave_prints_start_end_and_days() {
    let mut s = setup().await;
    let p = patient(&s, 41, None).await;
    let v = start(&mut s, p, "UMUM").await;
    let mut h = head(&s, v).await;
    // The visit took place on 10-12-2026 (header as loaded; the check reads it).
    h.visit_at = time::OffsetDateTime::new_utc(
        Date::from_calendar_date(2026, Month::December, 10).unwrap(),
        time::Time::from_hms(3, 0, 0).unwrap(),
    );
    let issue = |purpose: &'static str, start: &'static str, days: &'static str| {
        let st = s.st.clone();
        let admin = s.admin_user.clone();
        let h = h.clone();
        async move {
            let mut tx = st.db.begin().await.unwrap();
            let out = documents::issue_sick_leave(
                &mut tx,
                &st.files,
                &admin,
                &ClientInfo::default(),
                &h,
                &SickLeaveForm {
                    purpose: purpose.into(),
                    start_date: start.into(),
                    days: days.into(),
                },
                Date::from_calendar_date(2026, Month::December, 10).unwrap(),
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
            out
        }
    };
    for (purpose, wording) in [
        ("work", "Tidak bisa masuk kerja karena sakit"),
        ("school", "Tidak bisa masuk sekolah/kuliah karena sakit"),
    ] {
        let Outcome::Done(id) = issue(purpose, "2026-12-10", "2").await else {
            panic!()
        };
        let d = doc(&s, id).await;
        let text = joined(&texts(&d, false));
        for want in ["10-12-2026", "11-12-2026", "2 hari", wording] {
            assert!(text.contains(want), "missing {want}: {text}");
        }
        let row: (String, Date, Date, i32) = sqlx::query_as(
            "SELECT purpose::text, start_date, end_date, days FROM sick_leave WHERE document_id = $1",
        )
        .bind(id)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
        assert_eq!(row.0, purpose);
        assert_eq!(
            row.2,
            Date::from_calendar_date(2026, Month::December, 11).unwrap()
        );
        assert_eq!(row.3, 2);
    }
    // Limits (D-087).
    assert_eq!(
        issue("work", "2026-12-10", "0").await,
        Outcome::Invalid("sick-error-days")
    );
    assert_eq!(
        issue("work", "2026-12-10", "31").await,
        Outcome::Invalid("sick-error-days")
    );
    assert_eq!(
        issue("work", "2026-12-09", "1").await,
        Outcome::Invalid("sick-error-start")
    );
    assert_eq!(
        issue("work", "2027-01-10", "1").await,
        Outcome::Invalid("sick-error-start")
    );
    assert_eq!(
        issue("holiday", "", "1").await,
        Outcome::Invalid("sick-error-purpose")
    );
    assert!(matches!(
        issue("work", "2027-01-09", "30").await,
        Outcome::Done(_)
    ));
    // The sick_leave row is insert-only.
    let err = sqlx::query("UPDATE sick_leave SET days = 3")
        .execute(&s.db.app)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("insert-only") || err.to_string().contains("permission"));
    s.db.drop().await;
}

/// D-091: an incomplete letterhead is flagged on Home and on the visit, with a link to
/// Settings; printing is not refused.
#[tokio::test]
async fn an_incomplete_letterhead_is_flagged_on_home_and_the_visit() {
    let mut s = setup().await;
    let p = patient(&s, 31, None).await;
    let v = start(&mut s, p, "UMUM").await;
    let warned = |body: &str| {
        body.contains("Kop surat belum lengkap") || body.contains("letterhead is incomplete")
    };
    // The setup leaves the practice name empty.
    let home = s.admin.get("/").await.body;
    assert!(
        warned(&home) && home.contains(r#"href="/settings""#),
        "{home}"
    );
    assert!(warned(&s.admin.get(&format!("/visits/{v}/fee")).await.body));
    // The Assistant's home has no Admin items.
    assert!(!warned(&s.asst.get("/").await.body));

    let mut conn = s.st.db.acquire().await.unwrap();
    let mut f = dentalicord::settings::get(&mut conn).await.unwrap().form;
    f.practice_name = "Praktik drg. Ayu".into();
    dentalicord::settings::save(&mut conn, &s.admin_user, &ClientInfo::default(), &f)
        .await
        .unwrap();
    drop(conn);
    assert!(!warned(&s.admin.get("/").await.body));
    assert!(!warned(
        &s.admin.get(&format!("/visits/{v}/fee")).await.body
    ));
    s.db.drop().await;
}

// --- Consent, visit summary, access, immutability ------------------------------------------------

#[tokio::test]
async fn consent_summary_and_admin_only() {
    let mut s = setup().await;
    let p = patient(&s, 51, None).await;
    let v = start(&mut s, p, "BPJS").await;

    // No consent yet.
    let r = s
        .admin
        .post(&format!("/visits/{v}/print/consent"), &[])
        .await;
    assert!(r.location.unwrap().contains("err=doc-error-no-consent"));
    let save = |decision: &'static str, procedure: &'static str| {
        vec![
            ("procedure_text", procedure),
            ("item_risk", "Bengkak dan nyeri"),
            ("given_risk", "on"),
            ("signer_name", "Tn. Ahmad Contoh"),
            ("signer_relationship", "Ayah"),
            ("bpjs_not_covered", "on"),
            ("bpjs_not_covered_reason", "Tindakan estetik"),
            ("witness_names", "Sari, Budi"),
            ("decision", decision),
        ]
    };
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/consent"),
            &save("agreed", "Odontektomi gigi 38"),
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"));
    let id = print(&mut s, &format!("/visits/{v}/print/consent"), &[]).await;
    let d = doc(&s, id).await;
    assert!(d.number.as_deref().unwrap().starts_with("IC/"));
    let text = joined(&texts(&d, false));
    for want in [
        "Odontektomi gigi 38",
        "Bengkak dan nyeri",
        "TIDAK TERCOVER BPJS",
        "Tindakan estetik",
        "Saksi 1",
        "(Sari)",
        "(Budi)",
        "SETUJU",
        "MENOLAK",
    ] {
        assert!(text.contains(want), "missing {want}");
    }
    // Same content: same document. Changed: the old one is void (D-087).
    assert_eq!(
        print(&mut s, &format!("/visits/{v}/print/consent"), &[]).await,
        id
    );
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/consent"),
            &save("agreed", "Odontektomi gigi 48"),
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"));
    assert!(doc(&s, id).await.void_auto);

    // Visit summary: only for a finalized revision.
    let r = s
        .admin
        .post(&format!("/visits/{v}/print/summary"), &[])
        .await;
    assert!(r.location.unwrap().contains("err=doc-error-summary-draft"));
    s.admin
        .post(
            &format!("/visits/{v}/anamnesis"),
            &[("complaint", "Gigi belakang sakit")],
        )
        .await;
    let r = s
        .admin
        .post(
            &format!("/visits/{v}/prescription"),
            &[
                ("drug_name", "Parasetamol"),
                ("strength", "500 mg"),
                ("dosage_form", "tablet"),
                ("quantity", "10"),
                ("signa", "3 x 1"),
                ("dispensing", "pharmacy"),
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=rx_added"));
    let csrf = s.admin.csrf.clone().unwrap();
    let r = s
        .admin
        .raw(
            "POST",
            &format!("/visits/{v}/teeth/16"),
            &[
                ("content-type", "application/json"),
                ("x-csrf-token", &csrf),
            ],
            br#"{"has_calculus":true,"entries":[{"surfaces":"O","code":"cof"}]}"#.to_vec(),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.status);
    let r = s.admin.post(&format!("/visits/{v}/finalize"), &[]).await;
    assert!(r.location.unwrap().ends_with("msg=locked"), "finalize");
    let rev = head(&s, v).await.revision_id;
    let sid = print(
        &mut s,
        &format!("/visits/{v}/print/summary"),
        &[("revision_id", &rev.to_string())],
    )
    .await;
    let sd = doc(&s, sid).await;
    assert!(sd.number.is_none());
    let text = joined(&texts(&sd, false));
    assert!(
        text.contains("RINGKASAN KUNJUNGAN") && text.contains("Gigi belakang sakit"),
        "{text}"
    );
    // Readable (D-091): the allergy line, dates as on the other documents, the R/ line
    // and the PDF titled by the document's name.
    let today = today_wib();
    let dmy = format!(
        "{:02}-{:02}-{}",
        today.day(),
        u8::from(today.month()),
        today.year()
    );
    assert!(text.contains("Tidak ada alergi yang diketahui"), "{text}");
    assert!(text.contains(&dmy), "{text}");
    assert!(
        text.contains("R/") && text.contains("Parasetamol tab 500 mg"),
        "{text}"
    );
    assert!(
        !text.contains("visit-step") && !text.contains("pdf-summary"),
        "{text}"
    );
    let bytes = pdf_bytes(&mut s, sid).await;
    assert!(
        bytes.windows(19).any(|w| w == b"Ringkasan kunjungan"),
        "title"
    );
    assert_eq!(
        print(
            &mut s,
            &format!("/visits/{v}/print/summary"),
            &[("revision_id", &rev.to_string())]
        )
        .await,
        sid,
        "one stored summary per revision"
    );
    // Lists: the visit page and the patient page show the documents.
    let page = s.admin.get(&format!("/visits/{v}/finish")).await.body;
    assert!(page.contains(&format!("/documents/{sid}/pdf")));
    let page = s.admin.get(&format!("/patients/{p}")).await.body;
    assert!(page.contains(&format!("/documents/{id}/pdf")));

    // Assistant: no PDFs, no printing, no documents list.
    for path in [
        format!("/documents/{id}/pdf"),
        format!("/documents/{id}/void.pdf"),
    ] {
        let r = s.asst.get(&path).await;
        assert!(
            matches!(r.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{path}"
        );
    }
    let r = s
        .asst
        .post(&format!("/visits/{v}/print/consent"), &[])
        .await;
    assert!(matches!(
        r.status,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));
    let page = s.asst.get(&format!("/patients/{p}")).await.body;
    assert!(!page.contains("/documents/"));

    // Issued documents are immutable for the runtime role, even by SQL.
    let err = sqlx::query("UPDATE document SET snapshot = '{}' WHERE id = $1")
        .bind(id)
        .execute(&s.db.app)
        .await
        .unwrap_err();
    assert!(!err.to_string().is_empty());
    let err = sqlx::query("DELETE FROM document WHERE id = $1")
        .bind(id)
        .execute(&s.db.app)
        .await
        .unwrap_err();
    assert!(!err.to_string().is_empty());
    let err = sqlx::query("UPDATE document SET status = 'issued', voided_at = NULL, voided_by = NULL, void_auto = false WHERE id = $1")
        .bind(id)
        .execute(&s.db.owner)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("void"), "{err}");
    s.db.drop().await;
}

// --- Criterion 10 ---------------------------------------------------------------------------

#[tokio::test]
async fn a_one_page_document_renders_quickly() {
    let mut s = setup().await;
    let p = patient(&s, 61, None).await;
    let v = start(&mut s, p, "UMUM").await;
    rx_line(&mut s, v, "Asam mefenamat", "10").await;
    let id = print(&mut s, &format!("/visits/{v}/print/resep"), &[]).await;
    let d = doc(&s, id).await;
    let render = |i: usize| {
        // A different snapshot each time, so Typst's memoization cannot reuse a layout.
        let mut snap = d.snapshot.clone();
        snap["patient"]["name"] = serde_json::Value::String(format!("Pasien Uji {i}"));
        snap["c"]["lines"][0]["signa"] = serde_json::Value::String(format!("S {i} dd I"));
        let t = Instant::now();
        pdf::render(&pdf::Input {
            template: "resep",
            snapshot: &snap,
            logo: None,
            void: false,
        })
        .unwrap();
        t.elapsed()
    };
    let cold = render(0); // the first render in the process also loads the fonts
    eprintln!("first render in the process: {cold:?}");
    let mut times: Vec<_> = (1..=5).map(render).collect();
    times.sort();
    let median = times[2];
    eprintln!("one-page render, median of 5: {median:?}");
    // The 500 ms target is for a release build on the server; debug builds are slower.
    if !cfg!(debug_assertions) {
        assert!(median.as_millis() < 500, "{median:?}");
    }
    s.db.drop().await;
}
