//! `dev seed`: a synthetic dataset loaded through the real tables, consistent enough
//! for the app to show it.
#![allow(clippy::unwrap_used)]

mod common;

use common::{TestDb, add_regions, admin_client, state};
use dentalicord::dev::seed::{self, Options};

/// The codes the synthetic cases use, the tooth-condition codes and the regions.
async fn reference(db: &TestDb) {
    add_regions(db).await;
    let mut tx = db.owner.begin().await.unwrap();
    dentalicord::refdata::load(
        &mut tx,
        dentalicord::refdata::Kind::Odontogram,
        None,
        "test",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "INSERT INTO icd10_code (code, title_en, chapter, is_billable, code_set_version)
         SELECT c, 'Test ' || c, 'XI', true, 'test'
         FROM unnest(ARRAY['K02.1','K04.0','K04.7','K05.1','K03.6','K08.1']) c
         ON CONFLICT DO NOTHING",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO icd9cm_code (code, title_en, chapter, code_set_version)
         SELECT c, 'Test ' || c, '7', 'test'
         FROM unnest(ARRAY['23.2','23.70','23.09','96.54']) c
         ON CONFLICT DO NOTHING",
    )
    .execute(&db.owner)
    .await
    .unwrap();
}

fn options() -> Options {
    Options {
        patients: 40,
        visits: 150,
        seed: 5,
        document_days: 400,
        queue_today: 3,
    }
}

#[tokio::test]
async fn seed_writes_consistent_finalized_visits_with_invoices() {
    let db = TestDb::migrated().await;
    reference(&db).await;
    let st = state(&db);
    let (mut c, _) = admin_client(&db, &st, "seed.admin", "seed-admin-password-1").await;

    let r = seed::run(&db.owner, &st.keys, &st.files, &options())
        .await
        .unwrap();
    assert_eq!(r.patients, 40);
    assert_eq!(r.visits, 150);
    assert!(r.settings_filled);
    assert_eq!(r.catalogue_items, 4);
    assert_eq!(r.invoices_paid + r.invoices_unpaid, 150);
    assert_eq!(r.queued, 3);

    let q = |sql: &'static str| {
        let pool = db.owner.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(q("SELECT count(*) FROM patient").await, 40);
    // Every visit is finalized, with a primary diagnosis, a procedure and an invoice.
    assert_eq!(
        q(
            "SELECT count(*) FROM visit v JOIN visit_revision r ON r.id = v.current_revision_id
           WHERE r.status = 'finalized' AND r.finalized_at >= v.visit_at"
        )
        .await,
        150
    );
    assert_eq!(
        q("SELECT count(*) FROM visit_diagnosis WHERE is_primary").await,
        150
    );
    assert_eq!(q("SELECT count(*) FROM visit_procedure").await, 150);
    // Invoices: issued with a number, totals match the lines, paid ones fully allocated.
    assert_eq!(
        q("SELECT count(*) FROM invoice i
           WHERE i.number ~ '^NOTA/[0-9]{4}/[0-9]{5}$' AND i.status <> 'draft'
             AND i.total = (SELECT sum(line_total) FROM invoice_line WHERE invoice_id = i.id)")
        .await,
        150
    );
    assert_eq!(
        q(
            "SELECT count(*) FROM invoice i WHERE i.status = 'paid' AND i.total <>
             coalesce((SELECT sum(amount) FROM payment_allocation WHERE invoice_id = i.id), 0)"
        )
        .await,
        0
    );
    assert_eq!(
        q("SELECT count(*) FROM invoice WHERE status = 'issued'").await,
        i64::try_from(r.invoices_unpaid).unwrap()
    );
    // Nota numbers run in date order within a year.
    assert_eq!(
        q("SELECT count(*) FROM (
             SELECT number, lag(number) OVER (PARTITION BY substr(number, 6, 4)
                                              ORDER BY issued_at, id) AS prev
             FROM invoice) x WHERE prev IS NOT NULL AND prev > number")
        .await,
        0
    );
    // A non-zero price on every self-pay line (the catalogue has prices).
    assert_eq!(
        q("SELECT count(*) FROM invoice_line WHERE coverage = 'self_pay' AND unit_price <= 0")
            .await,
        0
    );
    // Each seeded visit is in the audit log; no plaintext identifiers are stored.
    assert_eq!(
        q("SELECT count(*) FROM audit_log WHERE entity_type = 'visit' AND action = 'create'").await,
        150
    );
    assert_eq!(
        q("SELECT count(*) FROM document WHERE status = 'issued'").await,
        i64::try_from(r.documents).unwrap()
    );
    assert!(r.documents > 0);
    assert!(
        !dentalicord::settings::letterhead_missing(&mut db.owner.acquire().await.unwrap())
            .await
            .unwrap()
    );

    // No office data, so no empty office heading on the letterhead.
    assert_eq!(
        q("SELECT count(*) FROM practice_settings WHERE show_office_block").await,
        0
    );

    // The app shows a seeded visit and its patient's bill.
    let visit = q("SELECT max(id) FROM visit").await;
    for step in ["anamnesis", "diagnoses", "procedures", "fee", "finish"] {
        let page = c.get(&format!("/visits/{visit}/{step}")).await;
        assert_eq!(page.status, 200, "{step}");
    }
    let fee = c.get(&format!("/visits/{visit}/fee")).await;
    assert!(fee.body.contains("NOTA/"));
    let patient = q("SELECT patient_id FROM visit WHERE id = (SELECT max(id) FROM visit)").await;
    let bill = c.get(&format!("/patients/{patient}/billing")).await;
    assert_eq!(bill.status, 200);
    assert!(bill.body.contains("NOTA/"));

    db.drop().await;
}

#[tokio::test]
async fn seed_refuses_a_database_with_imported_patients() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    common::add_user(
        &db,
        "seed.admin2",
        dentalicord::auth::Role::Admin,
        "seed-admin-password-2",
        false,
    )
    .await;
    sqlx::query(
        "INSERT INTO import_run (source_file, source_hash, mode) VALUES ('register.xlsx', repeat('a', 64), 'apply')",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    let err = seed::run(&db.owner, &st.keys, &st.files, &options())
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("refusing"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM patient")
            .fetch_one(&db.owner)
            .await
            .unwrap(),
        0
    );
    db.drop().await;
}
