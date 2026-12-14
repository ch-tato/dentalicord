//! M2 acceptance criterion 10: reference data loads from source files, records its
//! version, is idempotent, and fails when a shortlisted code is missing.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};

use common::{TestDb, admin_client, state};
use dentalicord::refdata::{Kind, load};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

async fn count(db: &TestDb, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&db.owner).await.unwrap()
}

async fn load_one(
    db: &TestDb,
    kind: Kind,
    file: Option<&Path>,
    version: &str,
) -> anyhow::Result<dentalicord::refdata::LoadReport> {
    let mut tx = db.owner.begin().await.unwrap();
    let r = load(&mut tx, kind, file, version).await;
    if r.is_ok() {
        tx.commit().await.unwrap();
    }
    r
}

#[tokio::test]
async fn reference_data_loads_once_and_checks_shortlists() {
    let db = TestDb::migrated().await;
    let icd10 = fixture("icd10-sample.xml");
    let icd9 = fixture("icd9cm-sample.txt");
    let regions = fixture("wilayah-sample.sql");

    let r = load_one(&db, Kind::Icd10, Some(&icd10), "WHO ICD-10 2019")
        .await
        .unwrap();
    assert!(!r.unchanged);
    assert_eq!(r.rows, 23);
    load_one(&db, Kind::Icd9cm, Some(&icd9), "CMS ICD-9-CM v32 (FY2015)")
        .await
        .unwrap();
    let rg = load_one(&db, Kind::Regions, Some(&regions), "test@abc123")
        .await
        .unwrap();
    assert_eq!(
        rg.version,
        "Data Kode Wilayah sesuai Keputusan Uji No 1 @ test@abc123"
    );
    load_one(&db, Kind::Odontogram, None, "Kemenkes 2014")
        .await
        .unwrap();

    // Shortlists (D-016) and parsed details.
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM icd10_code WHERE is_dental_shortlist"
        )
        .await,
        22
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM icd9cm_code WHERE is_dental_shortlist"
        )
        .await,
        11
    );
    let k02: (String, bool, String) =
        sqlx::query_as("SELECT title_en, is_billable, chapter FROM icd10_code WHERE code = 'K02'")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(
        k02,
        ("Test title K02 & more".to_owned(), false, "XI".to_owned())
    );
    let village: (String, String, String) = sqlx::query_as(
        "SELECT name, level::text, parent_code FROM region WHERE code = '99.01.01.2002'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        village,
        (
            "Desa Ba'u".to_owned(),
            "village".to_owned(),
            "99.01.01".to_owned()
        )
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM tooth_condition_code").await,
        33
    );

    // A second load of the same file changes nothing (not even the load time).
    let before: Vec<(String, time::OffsetDateTime)> =
        sqlx::query_as("SELECT kind, loaded_at FROM ref_dataset ORDER BY kind")
            .fetch_all(&db.owner)
            .await
            .unwrap();
    assert!(
        load_one(&db, Kind::Icd10, Some(&icd10), "WHO ICD-10 2019")
            .await
            .unwrap()
            .unchanged
    );
    assert!(
        load_one(&db, Kind::Regions, Some(&regions), "test@abc123")
            .await
            .unwrap()
            .unchanged
    );
    assert!(
        load_one(&db, Kind::Odontogram, None, "Kemenkes 2014")
            .await
            .unwrap()
            .unchanged
    );
    let after: Vec<(String, time::OffsetDateTime)> =
        sqlx::query_as("SELECT kind, loaded_at FROM ref_dataset ORDER BY kind")
            .fetch_all(&db.owner)
            .await
            .unwrap();
    assert_eq!(before, after);

    // Admin label edits survive a reload of a new file version.
    sqlx::query("UPDATE icd10_code SET label_id = 'Karies gigi' WHERE code = 'K02'")
        .execute(&db.owner)
        .await
        .unwrap();
    let dir = tempfile_dir();
    let missing = dir.join("icd10-missing.xml");
    let text = std::fs::read_to_string(&icd10).unwrap();
    std::fs::write(
        &missing,
        text.replace(r#"<Class code="Z46.4""#, r#"<Class code="Z99.9""#),
    )
    .unwrap();
    let err = load_one(&db, Kind::Icd10, Some(&missing), "WHO ICD-10 2019 b")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Z46.4"), "{err}");
    // Nothing of the failed load was written.
    assert_eq!(
        count(&db, "SELECT count(*) FROM icd10_code WHERE code = 'Z99.9'").await,
        0
    );
    let v: String = sqlx::query_scalar("SELECT version FROM ref_dataset WHERE kind = 'icd10'")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(v, "WHO ICD-10 2019");
    let renamed = dir.join("icd10-renamed.xml");
    std::fs::write(
        &renamed,
        text.replace("Test title K02 &amp; more", "Renamed K02"),
    )
    .unwrap();
    load_one(&db, Kind::Icd10, Some(&renamed), "WHO ICD-10 2019 c")
        .await
        .unwrap();
    let k02: (String, Option<String>) =
        sqlx::query_as("SELECT title_en, label_id FROM icd10_code WHERE code = 'K02'")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(
        k02,
        ("Renamed K02".to_owned(), Some("Karies gigi".to_owned()))
    );
    // ICD-9-CM: a missing extra code fails too.
    let icd9_missing = dir.join("icd9-missing.txt");
    std::fs::write(
        &icd9_missing,
        std::fs::read_to_string(&icd9)
            .unwrap()
            .replace("9654 Test scaling\n", ""),
    )
    .unwrap();
    assert!(
        load_one(&db, Kind::Icd9cm, Some(&icd9_missing), "x")
            .await
            .is_err()
    );

    // Versions are shown in the settings screen.
    let st = state(&db);
    let (mut admin, _) = admin_client(&db, &st, "drg.ayu", "kopi susu di teras").await;
    let page = admin.get("/settings").await.body;
    for v in [
        "WHO ICD-10 2019 c",
        "CMS ICD-9-CM v32 (FY2015)",
        "Keputusan Uji No 1 @ test@abc123",
        "Kemenkes 2014",
    ] {
        assert!(page.contains(v), "settings page misses {v}");
    }
    std::fs::remove_dir_all(dir).unwrap();
    db.drop().await;
}

fn tempfile_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("dentalicord-ref-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
