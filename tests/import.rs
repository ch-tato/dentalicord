//! M2 acceptance criterion 12: the register dry run gives counts and an issue report
//! with no patient values. Runs on a generated synthetic workbook.
#![allow(clippy::unwrap_used)]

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

#[test]
fn register_dry_run_counts_and_reports_without_values() {
    #[rustfmt::skip]
    let rows: Vec<[Cell; 13]> = vec![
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
    ];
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
