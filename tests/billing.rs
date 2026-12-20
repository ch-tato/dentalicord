//! M4 acceptance criteria 6–10: invoice totals, typed and suggested prices, BPJS lines,
//! payments and deposits, Admin only. Synthetic data only.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;

use axum::http::StatusCode;
use common::{Client, TestDb, add_regions, add_user, admin_client, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role};
use dentalicord::billing::{self, Coverage, Invoice, InvoiceStatus};
use dentalicord::patients::identity::{Insurance, today_wib};
use dentalicord::queue::{self, Action, AddOutcome, Channel};
use dentalicord::refdata::{Kind, load};
use dentalicord::web::AppState;

const PW: &str = "kopi susu di teras";

struct Setup {
    db: TestDb,
    st: AppState,
    admin: Client,
    admin_id: i64,
    asst: Client,
    patients: Vec<i64>,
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
    let sari = user(&db, sari).await;
    let mut patients = vec![];
    for p in &dentalicord::dev::synth::generate(2, 0, 5).unwrap().patients {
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
            ],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=proc_added"));
}

/// Creates the visit's invoice from its procedures; returns its id.
async fn create_invoice(s: &mut Setup, visit: i64) -> i64 {
    let r = s.admin.post(&format!("/visits/{visit}/invoice"), &[]).await;
    assert!(r.location.unwrap().ends_with("msg=inv_saved"));
    sqlx::query_scalar("SELECT id FROM invoice WHERE visit_id = $1 AND status <> 'void'")
        .bind(visit)
        .fetch_one(&s.db.owner)
        .await
        .unwrap()
}

/// `POST /invoices/{id}`; returns the redirect's query (`msg=…` or `err=…`).
async fn act(s: &mut Setup, invoice: i64, fields: &[(&str, &str)]) -> String {
    let r = s.admin.post(&format!("/invoices/{invoice}"), fields).await;
    let loc = r.location.unwrap();
    loc.split_once('?').unwrap().1.to_owned()
}

async fn inv(s: &Setup, id: i64) -> Invoice {
    let mut conn = s.st.db.acquire().await.unwrap();
    billing::invoice(&mut conn, id).await.unwrap().unwrap()
}

async fn lines(s: &Setup, id: i64) -> Vec<billing::Line> {
    let mut conn = s.st.db.acquire().await.unwrap();
    billing::lines(&mut conn, id).await.unwrap()
}

async fn deposit(s: &Setup, patient: i64) -> i64 {
    let mut conn = s.st.db.acquire().await.unwrap();
    billing::deposit_balance(&mut conn, patient).await.unwrap()
}

async fn finalize(s: &mut Setup, visit: i64) {
    let r = s
        .admin
        .post(&format!("/visits/{visit}/finalize"), &[])
        .await;
    assert!(r.location.unwrap().ends_with("msg=locked"));
}

// --- Criterion 6 ---------------------------------------------------------------------------

#[tokio::test]
async fn discounts_by_percent_and_amount_and_too_large_is_refused() {
    let mut s = setup().await;
    let a = item(&mut s, "Tambal komposit", "23.20", "300000", false).await;
    let b = item(&mut s, "Scaling", "96.54", "200.000", false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v, a).await;
    procedure(&mut s, v, b).await;
    let id = create_invoice(&mut s, v).await;
    let i = inv(&s, id).await;
    assert_eq!(
        (i.subtotal, i.total, i.status),
        (500_000, 500_000, InvoiceStatus::Draft)
    );

    let d = |kind: &'static str, value: &'static str| {
        [
            ("action", "discount"),
            ("discount_kind", kind),
            ("discount_value", value),
        ]
    };
    assert_eq!(act(&mut s, id, &d("percent", "10")).await, "msg=inv_saved");
    let i = inv(&s, id).await;
    assert_eq!((i.discount_amount, i.total), (50_000, 450_000));
    assert_eq!(
        act(&mut s, id, &d("amount", "50.000")).await,
        "msg=inv_saved"
    );
    assert_eq!(inv(&s, id).await.total, 450_000);
    assert_eq!(
        act(&mut s, id, &d("amount", "500001")).await,
        "err=inv-error-discount-too-large"
    );
    assert_eq!(
        act(&mut s, id, &d("percent", "101")).await,
        "err=inv-error-percent"
    );
    assert_eq!(inv(&s, id).await.total, 450_000);
    // Removing a line that would leave the discount larger than the subtotal is refused.
    let big = lines(&s, id).await[0].id.to_string();
    assert_eq!(
        act(&mut s, id, &d("amount", "450000")).await,
        "msg=inv_saved"
    );
    assert_eq!(
        act(&mut s, id, &[("action", "remove_line"), ("line_id", &big)]).await,
        "err=inv-error-discount-too-large"
    );
    // The fee page shows the totals in rupiah.
    assert_eq!(act(&mut s, id, &d("percent", "10")).await, "msg=inv_saved");
    let page = s.admin.get(&format!("/visits/{v}/fee")).await;
    assert!(page.body.contains("Rp 450.000") || page.body.contains("Rp 450,000"));
    s.db.drop().await;
}

// --- Criterion 7 ---------------------------------------------------------------------------

#[tokio::test]
async fn typed_prices_and_suggested_price_changes_do_not_touch_old_invoices() {
    let mut s = setup().await;
    let free = item(&mut s, "Konsultasi khusus", "89.31", "", false).await;
    let priced = item(&mut s, "Tambal komposit", "23.20", "300000", false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v, free).await;
    procedure(&mut s, v, priced).await;
    let id = create_invoice(&mut s, v).await;
    let ls = lines(&s, id).await;
    assert_eq!(
        ls.iter().map(|l| l.unit_price).collect::<Vec<_>>(),
        [0, 300_000]
    );
    // Any typed price.
    let line = ls[0].id.to_string();
    let r = act(
        &mut s,
        id,
        &[
            ("action", "update_line"),
            ("line_id", &line),
            ("description", "Konsultasi khusus"),
            ("quantity", "1"),
            ("unit_price", "Rp 175.500"),
            ("coverage", "self_pay"),
        ],
    )
    .await;
    assert_eq!(r, "msg=inv_saved");
    assert_eq!(inv(&s, id).await.total, 475_500);
    // Price fields show thousands separators; app.js keeps them grouped while typing.
    let page = s.admin.get(&format!("/visits/{v}/fee")).await;
    assert!(page.body.contains(r#"value="175.500""#));
    assert!(page.body.contains(r#"value="300.000""#));
    assert!(page.body.contains("data-money"));
    assert!(!page.body.contains("invoicenya"));
    assert_eq!(
        act(&mut s, id, &[("action", "issue")]).await,
        "msg=inv_issued"
    );
    let number = inv(&s, id).await.number.unwrap();
    assert!(
        number.starts_with(&format!("NOTA/{}/", today_wib().year())),
        "{number}"
    );
    // An issued invoice is locked.
    assert_eq!(
        act(&mut s, id, &[("action", "remove_line"), ("line_id", &line)]).await,
        "err=inv-error-issued"
    );

    // Changing the suggested price keeps a history and changes no existing line.
    let r = s
        .admin
        .post(
            &format!("/settings/catalogue/{priced}"),
            &[
                ("name", "Tambal komposit"),
                ("default_code", "23.20"),
                ("suggested_price", "350000"),
                ("is_active", "on"),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let page = s.admin.get(&format!("/settings/catalogue/{priced}")).await;
    assert!(
        page.body.contains(r#"value="350.000""#),
        "edit form grouped"
    );
    assert_eq!(lines(&s, id).await[1].unit_price, 300_000);
    assert_eq!(inv(&s, id).await.total, 475_500);
    // The next visit gets the new price.
    finalize(&mut s, v).await;
    let v2 = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v2, priced).await;
    let id2 = create_invoice(&mut s, v2).await;
    assert_eq!(lines(&s, id2).await[0].unit_price, 350_000);
    s.db.drop().await;
}

// --- Criterion 8 ---------------------------------------------------------------------------

#[tokio::test]
async fn bpjs_covered_lines_default_to_bpjs_and_can_be_switched() {
    let mut s = setup().await;
    let covered = item(&mut s, "Cabut gigi", "23.01", "150000", true).await;
    let other = item(&mut s, "Tambal estetik", "23.20", "250000", false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "BPJS").await;
    procedure(&mut s, v, covered).await;
    procedure(&mut s, v, other).await;
    let id = create_invoice(&mut s, v).await;
    let ls = lines(&s, id).await;
    assert_eq!(
        ls.iter()
            .map(|l| (l.coverage, l.line_total))
            .collect::<Vec<_>>(),
        [(Coverage::Bpjs, 0), (Coverage::SelfPay, 250_000)]
    );
    assert_eq!(inv(&s, id).await.total, 250_000);
    let page = s.admin.get(&format!("/visits/{v}/fee")).await;
    assert!(page.body.contains("ditanggung BPJS") || page.body.contains("covered by BPJS"));
    // Admin switches the line to self-pay.
    let line = ls[0].id.to_string();
    let r = act(
        &mut s,
        id,
        &[
            ("action", "update_line"),
            ("line_id", &line),
            ("description", &ls[0].description),
            ("quantity", "1"),
            ("unit_price", "150000"),
            ("coverage", "self_pay"),
        ],
    )
    .await;
    assert_eq!(r, "msg=inv_saved");
    assert_eq!(inv(&s, id).await.total, 400_000);
    // On an UMUM visit the same item is self-pay.
    finalize_with_consent(&mut s, v).await;
    let v2 = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v2, covered).await;
    let id2 = create_invoice(&mut s, v2).await;
    assert_eq!(lines(&s, id2).await[0].coverage, Coverage::SelfPay);
    s.db.drop().await;
}

/// A BPJS visit with a self-pay line needs signed consent before it finalizes (criterion 5).
async fn finalize_with_consent(s: &mut Setup, v: i64) {
    s.admin
        .post(
            &format!("/visits/{v}/consent"),
            &[("signer_name", "Pasien sendiri"), ("decision", "agreed")],
        )
        .await;
    s.admin
        .post(
            &format!("/visits/{v}/consent/signed"),
            &[("action", "sign")],
        )
        .await;
    finalize(s, v).await;
}

// --- Criterion 9 ---------------------------------------------------------------------------

#[tokio::test]
async fn payments_set_the_status_and_overpayments_become_a_deposit() {
    let mut s = setup().await;
    let a = item(&mut s, "Tambal komposit", "23.20", "300000", false).await;
    let b = item(&mut s, "Scaling", "96.54", "200000", false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v, a).await;
    procedure(&mut s, v, b).await;
    let id = create_invoice(&mut s, v).await;
    let pay = |amount: &'static str| {
        [
            ("action", "pay"),
            ("amount", amount),
            ("method", "cash"),
            ("paid_on", ""),
        ]
    };
    // No payment on a draft.
    assert_eq!(
        act(&mut s, id, &pay("1000")).await,
        "err=inv-error-not-payable"
    );
    act(
        &mut s,
        id,
        &[
            ("action", "discount"),
            ("discount_kind", "percent"),
            ("discount_value", "10"),
        ],
    )
    .await;
    assert_eq!(
        act(&mut s, id, &[("action", "issue")]).await,
        "msg=inv_issued"
    );
    assert_eq!(inv(&s, id).await.status, InvoiceStatus::Issued);

    assert_eq!(act(&mut s, id, &pay("200.000")).await, "msg=paid");
    let i = inv(&s, id).await;
    assert_eq!(
        (i.status, i.paid, i.due()),
        (InvoiceStatus::PartiallyPaid, 200_000, 250_000)
    );
    assert_eq!(act(&mut s, id, &pay("250000")).await, "msg=paid");
    let i = inv(&s, id).await;
    assert_eq!((i.status, i.due()), (InvoiceStatus::Paid, 0));
    assert_eq!(
        act(&mut s, id, &pay("1000")).await,
        "err=inv-error-not-payable"
    );
    assert_eq!(deposit(&s, p).await, 0);
    finalize(&mut s, v).await;

    // Overpayment: 150,000 on a 100,000 invoice leaves a 50,000 deposit.
    let c = item(&mut s, "Kontrol", "89.31", "100000", false).await;
    let v2 = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v2, c).await;
    let id2 = create_invoice(&mut s, v2).await;
    act(&mut s, id2, &[("action", "issue")]).await;
    assert_eq!(act(&mut s, id2, &pay("150000")).await, "msg=paid");
    assert_eq!(inv(&s, id2).await.status, InvoiceStatus::Paid);
    assert_eq!(deposit(&s, p).await, 50_000);
    finalize(&mut s, v2).await;

    // A deposit taken on the billing page adds to it; both apply to the next invoice.
    let r = s
        .admin
        .post(
            &format!("/patients/{p}/deposits"),
            &[("amount", "20000"), ("method", "qris")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=deposit"));
    assert_eq!(deposit(&s, p).await, 70_000);
    let v3 = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v3, c).await;
    let id3 = create_invoice(&mut s, v3).await;
    act(&mut s, id3, &[("action", "issue")]).await;
    let i = inv(&s, id3).await;
    assert_eq!(
        (i.status, i.paid, i.due()),
        (InvoiceStatus::PartiallyPaid, 70_000, 30_000)
    );
    assert_eq!(deposit(&s, p).await, 0);
    let page = s.admin.get(&format!("/patients/{p}/billing")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Rp 30.000") || page.body.contains("Rp 30,000"));

    // Voiding the applied deposit puts it back and reopens the amount due.
    let alloc: i64 = sqlx::query_scalar(
        "SELECT id FROM payment_allocation WHERE invoice_id = $1 AND from_deposit ORDER BY id LIMIT 1",
    )
    .bind(id3)
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    let r = s
        .admin
        .post(
            &format!("/allocations/{alloc}/void"),
            &[("reason", "salah pasien")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=pay_void"));
    assert!(deposit(&s, p).await > 0);
    assert!(inv(&s, id3).await.due() > 30_000);

    // Payments and allocations can only be voided, never changed or deleted.
    for sql in [
        "UPDATE payment SET amount = 1",
        "DELETE FROM payment",
        "DELETE FROM payment_allocation",
        "UPDATE invoice_line SET unit_price = 1",
        "DELETE FROM invoice",
    ] {
        assert!(
            sqlx::query(sql).execute(&s.db.app).await.is_err(),
            "{sql} succeeded"
        );
    }
    s.db.drop().await;
}

// --- Criterion 10 --------------------------------------------------------------------------

#[tokio::test]
async fn assistant_cannot_see_invoices_payments_or_discounts() {
    let mut s = setup().await;
    let a = item(&mut s, "Tambal komposit", "23.20", "300000", false).await;
    let p = s.patients[0];
    let v = start(&mut s, p, "UMUM").await;
    procedure(&mut s, v, a).await;
    let id = create_invoice(&mut s, v).await;
    act(&mut s, id, &[("action", "issue")]).await;
    let pay = s
        .admin
        .post(
            &format!("/invoices/{id}"),
            &[("action", "pay"), ("amount", "100000"), ("method", "cash")],
        )
        .await;
    assert!(pay.location.unwrap().ends_with("msg=paid"));
    let payment: i64 = sqlx::query_scalar("SELECT id FROM payment")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();

    for path in [
        format!("/visits/{v}/fee"),
        format!("/patients/{p}/billing"),
        "/settings/catalogue".to_owned(),
    ] {
        assert_eq!(
            s.asst.get(&path).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    for (path, fields) in [
        (
            format!("/invoices/{id}"),
            vec![
                ("action", "discount"),
                ("discount_kind", "amount"),
                ("discount_value", "1"),
            ],
        ),
        (
            format!("/invoices/{id}"),
            vec![("action", "pay"), ("amount", "1"), ("method", "cash")],
        ),
        (format!("/visits/{v}/invoice"), vec![]),
        (format!("/payments/{payment}/void"), vec![("reason", "x")]),
        (
            format!("/patients/{p}/deposits"),
            vec![("amount", "1"), ("method", "cash")],
        ),
    ] {
        let r = s.asst.post(&path, &fields).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    // The patient page and home show no money to the Assistant.
    let patient = s.asst.get(&format!("/patients/{p}")).await;
    let home = s.asst.get("/").await;
    for body in [&patient.body, &home.body] {
        for word in [
            "Rp ",
            "/billing",
            "Saldo deposit",
            "Deposit balance",
            "Nota belum lunas",
            "Unpaid invoices",
        ] {
            assert!(!body.contains(word), "{word}");
        }
    }
    // Admin sees them.
    let home = s.admin.get("/").await;
    assert!(home.body.contains(&inv(&s, id).await.number.unwrap()));
    let patient = s.admin.get(&format!("/patients/{p}")).await;
    assert!(patient.body.contains(&format!("/patients/{p}/billing")));
    let _ = s.admin_id;
    s.db.drop().await;
}

// --- Queue: finalizing ends the treatment --------------------------------------------------------

#[tokio::test]
async fn finalizing_a_visit_from_the_queue_marks_the_entry_done() {
    let mut s = setup().await;
    let p = s.patients[0];
    common::allergies_asked(&s.db, p).await;
    let admin = user(&s.db, s.admin_id).await;
    let cl = ClientInfo::default();
    let mut tx = s.st.db.begin().await.unwrap();
    let AddOutcome::Added { id, .. } = queue::add(
        &mut tx,
        &admin,
        &cl,
        today_wib(),
        p,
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
    let v = id_after(&r.location.unwrap(), "/visits/");
    finalize(&mut s, v).await;
    let status: String = sqlx::query_scalar("SELECT status::text FROM queue_entry WHERE id = $1")
        .bind(id)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(status, "done");
    s.db.drop().await;
}

/// The insurance status is shown as its label in both languages, never as the stored code.
#[tokio::test]
async fn insurance_status_is_shown_translated() {
    let mut s = setup().await;
    let p: i64 = sqlx::query_scalar(
        "SELECT patient_id FROM patient_version WHERE patient_id = ANY($1) \
         AND insurance_status = 'UMUM' ORDER BY patient_id LIMIT 1",
    )
    .bind(&s.patients)
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    let no: String = sqlx::query_scalar("SELECT patient_no FROM patient WHERE id = $1")
        .bind(p)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    let q = s
        .asst
        .post(
            "/queue",
            &[
                ("patient_id", p.to_string().as_str()),
                ("channel", "offline"),
                ("insurance", "UMUM"),
            ],
        )
        .await;
    assert!(q.location.is_some());
    let v = start(&mut s, p, "UMUM").await;
    for (locale, label) in [("id", "Umum"), ("en", "General (self-pay)")] {
        for c in [&mut s.admin, &mut s.asst] {
            c.get("/account").await;
            c.post("/account/locale", &[("locale", locale)]).await;
        }
        let pages = [
            s.admin.get(&format!("/patients/{p}")).await.body,
            s.admin
                .post("/patients/search", &[("q", no.as_str())])
                .await
                .body,
            s.asst.get("/queue").await.body,
            s.admin.get(&format!("/visits/{v}/anamnesis")).await.body,
        ];
        for (i, body) in pages.iter().enumerate() {
            assert!(body.contains(label), "{locale} page {i}");
            assert!(
                !body.contains(">UMUM<") && !body.contains("· UMUM"),
                "{locale} page {i}"
            );
        }
    }
    s.db.drop().await;
}
