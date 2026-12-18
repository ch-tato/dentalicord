//! M2 acceptance criterion 12: the register dry run gives counts and an issue report
//! with no patient values. Runs on a generated synthetic workbook.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::PathBuf;

use dentalicord::import::register::{self, Severity};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use time::macros::date;

enum Cell {
    S(&'static str),
    N(f64),
    D(u16, u8, u8),
    E,
}
use Cell::{D, E, N, S};

fn workbook(rows: &[[Cell; 13]]) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "dentalicord-register-{}.xlsx",
        rand::random::<u64>()
    ));
    let mut wb = Workbook::new();
    let date_fmt = Format::new().set_num_format("dd/mm/yyyy hh:mm");
    // Another sheet first, like the real workbook.
    wb.add_worksheet().set_name("MENU").unwrap();
    let ws = wb.add_worksheet();
    ws.set_name("DATA PASIEN").unwrap();
    let headers = [
        "",
        "WAKTU",
        "ID PASIEN",
        "NAMA",
        "JENIS",
        "STATUS PASIEN",
        "NAMA KK",
        "ALAMAT",
        "PEKERJAAN",
        "UMUR/ TGL LAHIR",
        "NO. TELPON",
        "NO. BPJS / KTP",
        "",
    ];
    for (c, h) in headers.iter().enumerate() {
        ws.write_string(0, c as u16, *h).unwrap();
        ws.write_string(2, c as u16, (c + 1).to_string()).unwrap();
    }
    ws.write_string(1, 4, "KELAMIN").unwrap();
    for (r, row) in rows.iter().enumerate() {
        let r = (r + 3) as u32;
        for (c, cell) in row.iter().enumerate() {
            let c = c as u16;
            match cell {
                S(s) => {
                    ws.write_string(r, c, *s).unwrap();
                }
                N(n) => {
                    ws.write_number(r, c, *n).unwrap();
                }
                D(y, m, d) => {
                    ws.write_datetime_with_format(
                        r,
                        c,
                        ExcelDateTime::from_ymd(*y, *m, *d).unwrap(),
                        &date_fmt,
                    )
                    .unwrap();
                }
                E => {}
            }
        }
    }
    wb.save(&path).unwrap();
    path
}

#[rustfmt::skip]
fn sample_rows() -> Vec<[Cell; 13]> {
    vec![
        // 1: clean, NIK as text, age as a number.
        [N(1.0), D(2020, 3, 1), S("P_1"), S("Tn. Budiman Uji"), S("L"), S("UMUM"), S("Budiman Uji"), S("Jl. Kenanga Uji 1"), S("guru"), N(45.0), S("0812 1111 2222"), S("9901010101010001"), E],
        // 2: lower-case id, BPJS as text with remainder, age text in months, faskes on BPJS.
        [N(2.0), D(2021, 5, 2), S("p_2"), S("Ny. Sumarni Uji"), S("p"), S("bBPJS"), S("Karyo Uji"), S("Dusun Melati Uji"), S("irt"), S("12 bln"), S("+62 813 3333 4444"), S("0001234567890/9901"), S("Puskesmas Uji")],
        // 3: no pronoun, sex unreadable, status unreadable, age text "1,5", BPJS lost zeros.
        [N(3.0), E, S("P_3"), S("Wartini Uji"), S("x"), S("lain"), S("-"), S("-"), S("-"), S("1,5"), S("123"), N(12345678901.0), S("Faskes Uji Lain")],
        // 4: duplicate of 1 (same person): merged.
        [N(4.0), D(2020, 3, 1), S("P_1"), S("Tn. Budiman Uji"), S("L"), S("UMUM"), S("Budiman Uji"), S("Jl. Kenanga Uji 1"), S("guru"), N(45.0), S("0812 1111 2222"), S("9901010101010001"), E],
        // 5: duplicate number, different person: renumbered, review.
        [N(5.0), D(2022, 1, 9), S("P_3"), S("Sdri Lestari Uji"), S("P"), S("BPJS"), S("Hadi Uji"), S("Jl. Mawar Uji"), S("pns"), D(1990, 7, 17), S("081255556666"), S("0009876543210"), E],
        // 6: empty name: rejected; 2004 registration date.
        [N(6.0), D(2004, 1, 1), S("P_6"), E, S("L"), S("UMUM"), S("Ayah Uji"), S("Jl. Uji"), S("-"), S("-"), S("0812"), S("-"), E],
        // 7: number differs from the sequence; NIK stored as a number (corrupted).
        [N(7.0), D(2023, 8, 8), S("P_70000"), S("An. Bocah Uji"), S("Ll"), S("umum"), S("Bapak Uji"), S("Jl. Uji 7"), S("pelajar"), N(9.0), S("085277778888"), N(9901010101010002.0), E],
        // Blank row.
        [E, E, E, E, E, E, E, E, E, E, E, E, E],
        // 8: invalid id.
        [N(8.0), D(2024, 2, 2), S("PX8"), S("By. Kecil Uji"), S("P"), S("UMUM"), S("Ibu Uji"), S("Jl. Uji 8"), S("-"), S("?"), S("089911112222"), E, E],
    ]
}

#[test]
fn register_dry_run_counts_and_reports_without_values() {
    let rows = sample_rows();
    let path = workbook(&rows);
    let r = register::dry_run(&path, date!(2026 - 12 - 14)).unwrap();
    let c = &r.counts;
    assert_eq!(c.source_rows, 8);
    assert_eq!(c.blank_rows, 1);
    assert_eq!(c.merged_duplicates, 1);
    assert_eq!(c.renumbered_duplicates, 1);
    assert_eq!(c.rejected, 1);
    assert_eq!(
        c.importable + c.rejected + c.merged_duplicates,
        c.source_rows
    );
    // Every imported patient lacks the emergency contact: all need completion (P-12).
    assert_eq!(c.needs_completion, c.importable);
    assert_eq!(c.with_nik, 2);
    assert_eq!(c.with_bpjs, 2);
    // P_70000 (sequence 7) and the duplicated P_3 do not count; the rejected P_6 still
    // reserves its number.
    assert_eq!(c.highest_valid_legacy_no, 6);

    let has = |row: usize, rule: &str, code: &str| {
        r.issues
            .iter()
            .any(|i| i.row == row && i.rule == rule && i.code == code)
    };
    assert!(has(5, "P-01", "patient_number_normalised"));
    assert!(has(6, "P-03", "pronoun_missing"));
    assert!(has(6, "P-04", "sex_unrecognised"));
    assert!(has(6, "P-05", "status_unrecognised"));
    assert!(has(6, "P-09", "phone_too_short"));
    assert!(has(6, "P-10", "bpjs_lost_leading_zeros"));
    assert!(has(6, "P-13", "faskes_on_non_bpjs_row"));
    assert!(has(6, "P-11", "registration_date_missing"));
    assert!(has(5, "P-10", "bpjs_with_remainder_note"));
    assert!(has(7, "P-02", "duplicate_merged"));
    assert!(has(8, "P-02", "duplicate_number_renumbered"));
    assert!(has(8, "P-03", "pronoun_not_in_list"));
    assert!(has(9, "P-03", "name_missing"));
    assert!(has(9, "P-11", "registration_date_implausible"));
    assert!(has(10, "P-02", "number_differs_from_sequence"));
    assert!(has(10, "P-10", "nik_corrupted_by_excel"));
    assert!(has(12, "P-01", "invalid_patient_number"));
    assert!(has(12, "P-08", "age_unreadable"));
    assert!(r.issues.iter().all(|i| i.severity <= Severity::Error));

    // The report names rows and rules, never a value.
    let out =
        std::env::temp_dir().join(format!("dentalicord-report-{}.csv", rand::random::<u64>()));
    register::write_report(&r, &out).unwrap();
    let report = std::fs::read_to_string(&out).unwrap();
    assert!(report.starts_with("sheet,row,field,rule,severity,issue\n"));
    for v in [
        "Budiman",
        "Sumarni",
        "Wartini",
        "Lestari",
        "Bocah",
        "Kecil",
        "Kenanga",
        "Melati",
        "Mawar",
        "Karyo",
        "Hadi",
        "Puskesmas",
        "guru",
        "irt",
        "pns",
        "pelajar",
        "0812",
        "1111",
        "2222",
        "3333",
        "9901",
        "0001234567890",
        "12345678901",
        "9876543210",
        "70000",
        "bln",
        "1,5",
        "P_1",
        "p_2",
        "PX8",
        "UMUM",
        "BPJS",
        "45",
    ] {
        assert!(!report.contains(v), "report contains a source value");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::remove_file(out).unwrap();
    std::fs::remove_file(path).unwrap();
}

async fn apply(
    db: &common::TestDb,
    keys: &dentalicord::crypto::Keyring,
    rows: &[[Cell; 13]],
) -> register::ApplyCounts {
    let path = workbook(rows);
    let r = register::dry_run(&path, date!(2026 - 12 - 14)).unwrap();
    let hash = register::file_hash(&path).unwrap();
    let mut conn = db.owner.acquire().await.unwrap();
    let a = register::apply(&mut conn, keys, &r, "register.xlsx", &hash)
        .await
        .unwrap();
    std::fs::remove_file(path).unwrap();
    let c = a.counts;
    assert_eq!(
        c.imported + c.already_imported + c.changed + c.rejected + c.merged_duplicates,
        c.source_rows,
        "reconciliation"
    );
    c
}

/// M6 criterion 8 (on a synthetic workbook): the apply step creates the patients with
/// their legacy numbers, reconciles, and a second run on the same file creates nothing.
#[tokio::test]
async fn register_apply_imports_reconciles_and_is_idempotent() {
    use dentalicord::patients::identity::{BPJS_DOMAIN, NIK_DOMAIN, PHONE_DOMAIN};
    let db = common::TestDb::migrated().await;
    let keys = dentalicord::crypto::Keyring::generate();
    let rows = sample_rows();
    let c = apply(&db, &keys, &rows).await;
    assert_eq!(c.source_rows, 8);
    assert_eq!((c.imported, c.kept_number, c.new_number), (6, 4, 2));
    assert_eq!(
        (
            c.rejected,
            c.merged_duplicates,
            c.already_imported,
            c.changed
        ),
        (1, 1, 0, 0)
    );
    // Highest valid legacy number is 6 (P_6 was rejected but keeps its number): the
    // renumbered duplicate and the invalid id get P_7 and P_8.
    assert_eq!(c.patient_no_next, 9);
    let numbers: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT patient_no, legacy_patient_no FROM patient ORDER BY id")
            .fetch_all(&db.owner)
            .await
            .unwrap();
    let nos: Vec<&str> = numbers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(nos, ["P_1", "P_2", "P_3", "P_70000", "P_7", "P_8"]);
    assert_eq!(
        numbers[1].1.as_deref(),
        Some("p_2"),
        "raw legacy number kept"
    );

    // Values landed where the mapping says, identifiers encrypted with blind indexes.
    let p1: (Option<String>, String, Option<time::Date>, bool, bool, time::OffsetDateTime) = sqlx::query_as(
        "SELECT v.pronoun::text, v.full_name, v.dob, v.dob_is_estimated, p.needs_completion, p.created_at
         FROM patient p JOIN patient_version v ON v.id = p.current_version_id WHERE p.patient_no = 'P_1'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(p1.0.as_deref(), Some("Tn."));
    assert_eq!(p1.1, "Budiman Uji");
    assert_eq!(p1.2, Some(date!(1975 - 03 - 01)));
    assert!(p1.3 && p1.4);
    assert_eq!(
        p1.5.to_offset(dentalicord::jobs::WIB).date(),
        date!(2020 - 03 - 01)
    );
    let by_index = |domain: &'static str, col: &'static str, v: &str| {
        let idx = keys.blind_index(domain, v);
        let db = &db;
        async move {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                "SELECT p.patient_no FROM patient p JOIN patient_version v ON v.id = p.current_version_id WHERE v.{col} = $1"
            )))
            .bind(idx)
            .fetch_optional(&db.owner)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        by_index(NIK_DOMAIN, "nik_bidx", "9901010101010001")
            .await
            .as_deref(),
        Some("P_1")
    );
    assert_eq!(
        by_index(BPJS_DOMAIN, "bpjs_no_bidx", "0001234567890")
            .await
            .as_deref(),
        Some("P_2")
    );
    assert_eq!(
        by_index(PHONE_DOMAIN, "phone_bidx", "081333334444")
            .await
            .as_deref(),
        Some("P_2")
    );
    // An Excel-corrupted NIK is not imported (P-10).
    let nik: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT v.nik_enc FROM patient p JOIN patient_version v ON v.id = p.current_version_id WHERE p.patient_no = 'P_70000'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert!(nik.is_none());
    // No plaintext identifier anywhere in the identity table.
    let dump: String =
        sqlx::query_scalar("SELECT string_agg(to_jsonb(v)::text, ' ') FROM patient_version v")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    for v in [
        "9901010101010001",
        "0001234567890",
        "081333334444",
        "081211112222",
    ] {
        assert!(!dump.contains(v));
    }

    // Audit, outbox, run record; issues carry codes, not values.
    let q = |sql: &'static str| {
        let db = &db;
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&db.owner)
                .await
                .unwrap()
        }
    };
    assert_eq!(
        q("SELECT count(*) FROM audit_log WHERE action = 'create' AND reason = 'register import'")
            .await,
        6
    );
    assert_eq!(
        q("SELECT count(*) FROM audit_log WHERE action = 'import' AND entity_type = 'import_run'")
            .await,
        1
    );
    assert_eq!(
        q("SELECT count(*) FROM outbox_event WHERE event = 'patient_upserted'").await,
        6
    );
    assert_eq!(
        q("SELECT count(*) FROM import_row").await,
        7,
        "6 imported + 1 merged"
    );
    let issues: String = sqlx::query_scalar(
        "SELECT string_agg(concat_ws(',', field, rule, severity, code), ';') FROM import_issue",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    for v in ["Budiman", "Kenanga", "9901", "0812", "guru"] {
        assert!(!issues.contains(v));
    }
    assert_eq!(
        q("SELECT count(*) FROM import_issue WHERE patient_id IS NULL AND row_no = 9").await,
        q("SELECT count(*) FROM import_issue WHERE row_no = 9").await,
        "rejected row links no patient"
    );

    // Second run, same file: nothing new.
    let c = apply(&db, &keys, &rows).await;
    assert_eq!((c.imported, c.already_imported, c.changed), (0, 6, 0));
    assert_eq!(q("SELECT count(*) FROM patient").await, 6);

    // The source changed: an edited row is reported, not re-imported; a new row is added.
    let mut rows = sample_rows();
    rows[1][7] = S("Dusun Melati Uji Baru");
    rows.push([
        N(9.0),
        D(2025, 1, 1),
        S("P_9"),
        S("Nn. Baru Uji"),
        S("P"),
        S("UMUM"),
        S("Ayah Baru"),
        S("Jl. Baru"),
        S("-"),
        N(20.0),
        S("081299990000"),
        S("9901010101010009"),
        E,
    ]);
    let c = apply(&db, &keys, &rows).await;
    assert_eq!(
        (c.imported, c.kept_number, c.already_imported, c.changed),
        (1, 1, 5, 1)
    );
    assert_eq!(c.patient_no_next, 10);
    let addr: String = sqlx::query_scalar(
        "SELECT v.addr_street FROM patient p JOIN patient_version v ON v.id = p.current_version_id WHERE p.patient_no = 'P_2'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        addr, "Dusun Melati Uji",
        "the app's data is never overwritten"
    );
    db.drop().await;
}
