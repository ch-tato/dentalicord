//! Phase A register import, dry run (DATA_MIGRATION.md §2, §4 rules P-01–P-13).
//!
//! Reads `DATA PASIEN` read-only (no macro runs), classifies every row, and writes an
//! issue report naming sheet, row, field, rule and severity: never a cell value. The
//! apply step comes with M6.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::Path;

use anyhow::Context;
use calamine::{Data, Reader, open_workbook_auto};
use time::{Date, Duration, Month};

pub const SHEET: &str = "DATA PASIEN";
/// Rows before this (0-based) are headers.
pub const FIRST_DATA_ROW: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    NeedsCompletion,
    NeedsReview,
    /// The row cannot be imported.
    Error,
}

impl Severity {
    pub fn code(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::NeedsCompletion => "needs_completion",
            Severity::NeedsReview => "needs_review",
            Severity::Error => "error",
        }
    }
}

/// One finding. Holds no source value by construction: only static codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// 1-based sheet row, as Excel shows it.
    pub row: usize,
    pub field: &'static str,
    pub rule: &'static str,
    pub severity: Severity,
    pub code: &'static str,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Counts {
    pub source_rows: usize,
    pub blank_rows: usize,
    pub importable: usize,
    pub rejected: usize,
    pub merged_duplicates: usize,
    pub renumbered_duplicates: usize,
    pub needs_review: usize,
    pub needs_completion: usize,
    pub with_nik: usize,
    pub with_bpjs: usize,
    pub with_estimated_dob: usize,
    pub highest_valid_legacy_no: u32,
}

pub struct Report {
    pub counts: Counts,
    pub issues: Vec<Issue>,
}

impl Report {
    /// Issue counts by `(rule, severity, code)`.
    pub fn summary(&self) -> BTreeMap<(&'static str, &'static str, &'static str), usize> {
        let mut m = BTreeMap::new();
        for i in &self.issues {
            *m.entry((i.rule, i.severity.code(), i.code)).or_default() += 1;
        }
        m
    }

    /// The issue report as CSV: `sheet,row,field,rule,severity,issue`.
    pub fn write_csv(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        writeln!(out, "sheet,row,field,rule,severity,issue")?;
        for i in &self.issues {
            writeln!(
                out,
                "{SHEET},{},{},{},{},{}",
                i.row,
                i.field,
                i.rule,
                i.severity.code(),
                i.code
            )?;
        }
        Ok(())
    }
}

/// What the row would become (kept in memory only; never written out).
struct Parsed {
    row: usize,
    seq: Option<u32>,
    number: Option<u32>,
    name_key: String,
    dob: Option<Date>,
    age_key: String,
    address_key: String,
    worst: Option<Severity>,
}

fn text(d: &Data) -> String {
    match d {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_owned(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 1e17 {
                format!("{f:.0}")
            } else {
                f.to_string()
            }
        }
        Data::Int(i) => i.to_string(),
        other => other.to_string().trim().to_owned(),
    }
}

/// Excel serial day number to a date (1900 system).
fn excel_date(serial: f64) -> Option<Date> {
    let base = Date::from_calendar_date(1899, Month::December, 30).ok()?;
    if !(1.0..2_958_466.0).contains(&serial) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    base.checked_add(Duration::days(serial.floor() as i64))
}

fn parse_text_date(s: &str) -> Option<Date> {
    let date_part = s.split([' ', 'T']).next()?;
    let p: Vec<&str> = date_part.split(['/', '-', '.']).collect();
    let [d, m, y] = p.as_slice() else { return None };
    let (d, m, y): (u8, u8, i32) = (d.parse().ok()?, m.parse().ok()?, y.parse().ok()?);
    Date::from_calendar_date(y, Month::try_from(m).ok()?, d).ok()
}

/// P-03: a leading pronoun token. `Some(Some(p))` = recognised; `Some(None)` = `Sdri`
/// (not in the list); `None` = no prefix.
fn split_pronoun(name: &str) -> (Option<Option<&'static str>>, String) {
    let trimmed = name.trim();
    let mut it = trimmed.splitn(2, |c: char| c.is_whitespace() || c == '.');
    let first = it.next().unwrap_or_default().to_lowercase();
    let rest = it
        .next()
        .unwrap_or_default()
        .trim_start_matches('.')
        .trim()
        .to_owned();
    let p = match first.as_str() {
        "tn" => Some(Some("Tn.")),
        "ny" => Some(Some("Ny.")),
        "sdr" => Some(Some("Sdr.")),
        "nn" => Some(Some("Nn.")),
        "an" | "ank" => Some(Some("An.")),
        "by" => Some(Some("By.")),
        "sdri" => Some(None),
        _ => None,
    };
    match p {
        Some(p) if !rest.is_empty() => (Some(p), rest),
        _ => (None, trimmed.to_owned()),
    }
}

fn norm_key(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// P-08: an age in months from a text cell, or `None`.
fn age_months_from_text(s: &str) -> Option<u32> {
    let lower = s.to_lowercase();
    let months = lower.contains("bln") || lower.contains("bulan");
    let cleaned: String = lower
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == ',' || *c == '.')
        .collect::<String>()
        .replace(',', ".");
    let cleaned = cleaned.trim_matches('.');
    if cleaned.is_empty() {
        return None;
    }
    let v: f64 = cleaned.parse().ok()?;
    if !(0.0..=130.0).contains(&v) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(if months {
        v.round() as u32
    } else {
        (v * 12.0).round() as u32
    })
}

fn months_before(d: Date, months: u32) -> Option<Date> {
    let total = d.year() * 12 + i32::from(u8::from(d.month())) - 1 - i32::try_from(months).ok()?;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    let m = Month::try_from(u8::try_from(m).ok()?).ok()?;
    let day = d.day().min(m.length(y));
    Date::from_calendar_date(y, m, day).ok()
}

/// Classifies every row of the register. `import_date` stands for "today".
pub fn analyse_range(range: &calamine::Range<Data>, import_date: Date) -> Report {
    let mut issues = vec![];
    let mut counts = Counts::default();
    let mut parsed: Vec<Parsed> = vec![];
    let empty = Data::Empty;

    for (i, cells) in range.rows().enumerate().skip(FIRST_DATA_ROW) {
        let row = i + 1;
        let cell = |c: usize| cells.get(c).unwrap_or(&empty);
        if (1..=12).all(|c| text(cell(c)).is_empty()) {
            counts.blank_rows += 1;
            continue;
        }
        counts.source_rows += 1;
        let mut row_issues: Vec<Issue> = vec![];
        let mut add = |field, rule, severity, code| {
            row_issues.push(Issue {
                row,
                field,
                rule,
                severity,
                code,
            });
        };

        // A: row sequence.
        let seq = match cell(0) {
            Data::Float(f) if *f >= 1.0 && f.fract() == 0.0 =>
            {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                Some(*f as u32)
            }
            Data::Int(n) => u32::try_from(*n).ok(),
            _ => None,
        };

        // C: P-01.
        let raw_id: String = text(cell(2))
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let upper = raw_id.to_uppercase();
        let number = upper
            .strip_prefix("P_")
            .or_else(|| upper.strip_prefix('P'))
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| *n > 0);
        if number.is_none() {
            add(
                "id_pasien",
                "P-01",
                Severity::NeedsReview,
                "invalid_patient_number",
            );
        } else if !raw_id.starts_with("P_") {
            add(
                "id_pasien",
                "P-01",
                Severity::Info,
                "patient_number_normalised",
            );
        }
        if let (Some(n), Some(s)) = (number, seq)
            && n != s
        {
            add(
                "id_pasien",
                "P-02",
                Severity::Info,
                "number_differs_from_sequence",
            );
        }

        // D: P-03.
        let name_raw = text(cell(3));
        let (pronoun, name) = split_pronoun(&name_raw);
        if name.is_empty() {
            add("nama", "P-03", Severity::Error, "name_missing");
        } else {
            match pronoun {
                Some(Some(_)) => {}
                Some(None) => add(
                    "nama",
                    "P-03",
                    Severity::NeedsCompletion,
                    "pronoun_not_in_list",
                ),
                None => add("nama", "P-03", Severity::NeedsCompletion, "pronoun_missing"),
            }
            if name.chars().count() > 200 {
                add("nama", "P-03", Severity::Error, "name_too_long");
            }
        }

        // E: P-04.
        let sex = text(cell(4));
        match sex.chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('L' | 'P') => {
                if sex.len() > 1 || sex.chars().any(|c| c.is_lowercase()) {
                    add("jenis_kelamin", "P-04", Severity::Info, "sex_normalised");
                }
            }
            _ => add(
                "jenis_kelamin",
                "P-04",
                Severity::NeedsReview,
                "sex_unrecognised",
            ),
        }

        // F: P-05.
        let status = text(cell(5)).to_uppercase();
        let is_bpjs = status.contains("BPJS");
        if !is_bpjs && !status.contains("UMUM") {
            add(
                "status_pasien",
                "P-05",
                Severity::NeedsReview,
                "status_unrecognised",
            );
        }

        // G: head of family.
        if text(cell(6)).is_empty() || text(cell(6)) == "-" {
            add(
                "nama_kk",
                "P-12",
                Severity::NeedsCompletion,
                "head_of_family_missing",
            );
        }

        // H: P-06.
        let address = text(cell(7));
        if address.is_empty() || address == "-" {
            add(
                "alamat",
                "P-06",
                Severity::NeedsCompletion,
                "address_missing",
            );
        }

        // I: P-07.
        let occupation = text(cell(8));
        if occupation.is_empty() || occupation == "-" {
            add(
                "pekerjaan",
                "P-07",
                Severity::NeedsCompletion,
                "occupation_missing",
            );
        }

        // B: P-11.
        let registered = match cell(1) {
            Data::DateTime(d) => excel_date(d.as_f64()),
            Data::Float(f) => excel_date(*f),
            Data::String(s) => {
                let d = parse_text_date(s);
                if d.is_none() {
                    add(
                        "waktu",
                        "P-11",
                        Severity::NeedsReview,
                        "registration_date_unreadable",
                    );
                }
                d
            }
            _ => {
                add("waktu", "P-11", Severity::Info, "registration_date_missing");
                None
            }
        };
        if let Some(d) = registered {
            if d.year() < 2014 {
                add(
                    "waktu",
                    "P-11",
                    Severity::NeedsReview,
                    "registration_date_implausible",
                );
            } else if d > import_date {
                add(
                    "waktu",
                    "P-11",
                    Severity::NeedsReview,
                    "registration_date_future",
                );
            }
        }

        // J: P-08.
        let mut dob = None;
        let mut age_key = String::new();
        let estimate = |months: u32, issues: &mut dyn FnMut(&'static str)| -> Option<Date> {
            match registered {
                Some(r) => months_before(r, months),
                None => {
                    issues("dob_estimate_needs_first_visit");
                    None
                }
            }
        };
        match cell(9) {
            Data::DateTime(d) => {
                dob = excel_date(d.as_f64());
                if dob.is_none_or(|d| d > import_date) {
                    add(
                        "umur_tgl_lahir",
                        "P-08",
                        Severity::NeedsReview,
                        "dob_implausible",
                    );
                    dob = None;
                }
            }
            Data::Float(f) if (0.0..=130.0).contains(f) => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let months = (f * 12.0).round() as u32;
                age_key = months.to_string();
                dob = estimate(months, &mut |c| {
                    add("umur_tgl_lahir", "P-08", Severity::NeedsCompletion, c);
                });
                if dob.is_some() {
                    counts.with_estimated_dob += 1;
                }
            }
            Data::String(s) => match age_months_from_text(s) {
                Some(months) => {
                    age_key = months.to_string();
                    add("umur_tgl_lahir", "P-08", Severity::Info, "age_text_cleaned");
                    dob = estimate(months, &mut |c| {
                        add("umur_tgl_lahir", "P-08", Severity::NeedsCompletion, c);
                    });
                    if dob.is_some() {
                        counts.with_estimated_dob += 1;
                    }
                }
                None => add(
                    "umur_tgl_lahir",
                    "P-08",
                    Severity::NeedsCompletion,
                    "age_unreadable",
                ),
            },
            Data::Empty => add(
                "umur_tgl_lahir",
                "P-08",
                Severity::NeedsCompletion,
                "dob_missing",
            ),
            _ => add(
                "umur_tgl_lahir",
                "P-08",
                Severity::NeedsCompletion,
                "age_unreadable",
            ),
        }

        // K: P-09.
        let phone_digits = crate::patients::identity::digits(&text(cell(10)));
        let phone = match phone_digits.strip_prefix("62") {
            Some(rest) => format!("0{rest}"),
            None => phone_digits,
        };
        if phone.is_empty() {
            add(
                "no_telpon",
                "P-09",
                Severity::NeedsCompletion,
                "phone_missing",
            );
        } else if phone.len() < 9 {
            add(
                "no_telpon",
                "P-09",
                Severity::NeedsReview,
                "phone_too_short",
            );
        } else if crate::patients::identity::normalize_phone(&phone).is_none() {
            add(
                "no_telpon",
                "P-09",
                Severity::NeedsCompletion,
                "phone_not_mobile_format",
            );
        }

        // L: P-10.
        let mut has_nik = false;
        match cell(11) {
            Data::Empty => add(
                "no_bpjs_ktp",
                "P-10",
                Severity::NeedsCompletion,
                "nik_missing",
            ),
            Data::Float(_) | Data::Int(_) => {
                let d = text(cell(11));
                match d.len() {
                    10..=12 => add(
                        "no_bpjs_ktp",
                        "P-10",
                        Severity::NeedsReview,
                        "bpjs_lost_leading_zeros",
                    ),
                    13 => {
                        counts.with_bpjs += 1;
                        add(
                            "no_bpjs_ktp",
                            "P-10",
                            Severity::Info,
                            "bpjs_stored_as_number",
                        );
                    }
                    15..=17 => add(
                        "no_bpjs_ktp",
                        "P-10",
                        Severity::NeedsReview,
                        "nik_corrupted_by_excel",
                    ),
                    _ => add(
                        "no_bpjs_ktp",
                        "P-10",
                        Severity::NeedsReview,
                        "identifier_unrecognised",
                    ),
                }
            }
            other => {
                let s = text(other);
                let first: String = s
                    .split('/')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != '.' && *c != '-')
                    .collect();
                let digits_only = !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit());
                if s == "-" {
                    add(
                        "no_bpjs_ktp",
                        "P-10",
                        Severity::NeedsCompletion,
                        "nik_missing",
                    );
                } else if digits_only && first.len() == 16 && !s.contains('/') {
                    has_nik = true;
                    counts.with_nik += 1;
                } else if digits_only && first.len() == 13 {
                    counts.with_bpjs += 1;
                    if s.contains('/') {
                        add(
                            "no_bpjs_ktp",
                            "P-10",
                            Severity::Info,
                            "bpjs_with_remainder_note",
                        );
                    }
                } else {
                    add(
                        "no_bpjs_ktp",
                        "P-10",
                        Severity::NeedsReview,
                        "identifier_unrecognised",
                    );
                }
            }
        }
        if !has_nik {
            add("nik", "P-12", Severity::NeedsCompletion, "nik_missing");
        }

        // M: P-13.
        let faskes = text(cell(12));
        if !faskes.is_empty() && !is_bpjs {
            add(
                "faskes",
                "P-13",
                Severity::NeedsReview,
                "faskes_on_non_bpjs_row",
            );
        }

        // P-12: never in the workbook.
        add(
            "emergency_contact",
            "P-12",
            Severity::NeedsCompletion,
            "emergency_contact_missing",
        );
        add(
            "head_of_family_occupation",
            "P-12",
            Severity::NeedsCompletion,
            "head_of_family_occupation_missing",
        );
        add(
            "addr_village_code",
            "P-12",
            Severity::NeedsCompletion,
            "region_missing",
        );

        let worst = row_issues.iter().map(|i| i.severity).max();
        parsed.push(Parsed {
            row,
            seq,
            number,
            name_key: norm_key(&name),
            dob,
            age_key,
            address_key: norm_key(&address),
            worst,
        });
        issues.extend(row_issues);
    }

    // P-02: duplicate numbers.
    let mut by_number: HashMap<u32, Vec<usize>> = HashMap::new();
    for (idx, p) in parsed.iter().enumerate() {
        if let Some(n) = p.number {
            by_number.entry(n).or_default().push(idx);
        }
    }
    let mut merged = vec![false; parsed.len()];
    let mut dup_review = vec![false; parsed.len()];
    for idxs in by_number.values().filter(|v| v.len() > 1) {
        let first = idxs[0];
        for &other in &idxs[1..] {
            let (a, b) = (&parsed[first], &parsed[other]);
            let same = a.name_key == b.name_key
                && a.address_key == b.address_key
                && (a.dob == b.dob || (!a.age_key.is_empty() && a.age_key == b.age_key));
            if same {
                merged[other] = true;
                issues.push(Issue {
                    row: b.row,
                    field: "id_pasien",
                    rule: "P-02",
                    severity: Severity::Info,
                    code: "duplicate_merged",
                });
            } else {
                dup_review[first] = true;
                dup_review[other] = true;
                issues.push(Issue {
                    row: b.row,
                    field: "id_pasien",
                    rule: "P-02",
                    severity: Severity::NeedsReview,
                    code: "duplicate_number_renumbered",
                });
                issues.push(Issue {
                    row: a.row,
                    field: "id_pasien",
                    rule: "P-02",
                    severity: Severity::NeedsReview,
                    code: "duplicate_number_kept",
                });
                counts.renumbered_duplicates += 1;
            }
        }
    }

    for (idx, p) in parsed.iter().enumerate() {
        if merged[idx] {
            counts.merged_duplicates += 1;
            continue;
        }
        let worst = if dup_review[idx] {
            p.worst.max(Some(Severity::NeedsReview))
        } else {
            p.worst
        };
        match worst {
            Some(Severity::Error) => counts.rejected += 1,
            w => {
                counts.importable += 1;
                if w == Some(Severity::NeedsReview) {
                    counts.needs_review += 1;
                }
                if w >= Some(Severity::NeedsCompletion) {
                    counts.needs_completion += 1;
                }
            }
        }
        // D-007: the highest *valid* number: matches the row sequence, not a duplicate.
        if let (Some(n), Some(s)) = (p.number, p.seq)
            && n == s
            && !dup_review[idx]
        {
            counts.highest_valid_legacy_no = counts.highest_valid_legacy_no.max(n);
        }
    }
    issues.sort_by_key(|i| (i.row, i.rule, i.field));
    Report { counts, issues }
}

/// Opens the workbook read-only and analyses the register sheet.
pub fn dry_run(path: &Path, import_date: Date) -> anyhow::Result<Report> {
    let mut wb = open_workbook_auto(path).with_context(|| format!("opening {}", path.display()))?;
    let range = wb
        .worksheet_range(SHEET)
        .with_context(|| format!("sheet {SHEET:?} not found"))?;
    Ok(analyse_range(&range, import_date))
}

/// Writes the CSV report (mode 0600 on Unix: it lists row numbers of real records).
pub fn write_report(report: &Report, path: &Path) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = std::io::BufWriter::new(opts.open(path)?);
    report.write_csv(&mut f)?;
    f.flush()?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn pronouns() {
        assert_eq!(
            split_pronoun("Tn. Budi"),
            (Some(Some("Tn.")), "Budi".into())
        );
        assert_eq!(
            split_pronoun("ank Sari"),
            (Some(Some("An.")), "Sari".into())
        );
        assert_eq!(split_pronoun("NY.Ani"), (Some(Some("Ny.")), "Ani".into()));
        assert_eq!(split_pronoun("Sdri Rina"), (Some(None), "Rina".into()));
        assert_eq!(split_pronoun("Anton"), (None, "Anton".into()));
        assert_eq!(split_pronoun("Tn."), (None, "Tn.".into()));
    }

    #[test]
    fn ages_from_text() {
        assert_eq!(age_months_from_text("´45"), Some(540));
        assert_eq!(age_months_from_text("1,5"), Some(18));
        assert_eq!(age_months_from_text("12 bln"), Some(12));
        assert_eq!(age_months_from_text("-"), None);
        assert_eq!(age_months_from_text("?"), None);
        assert_eq!(
            months_before(date!(2024 - 03 - 31), 1),
            Some(date!(2024 - 02 - 29))
        );
        assert_eq!(
            months_before(date!(2024 - 03 - 15), 540),
            Some(date!(1979 - 03 - 15))
        );
    }

    #[test]
    fn excel_serials() {
        assert_eq!(excel_date(45_000.5), Some(date!(2023 - 03 - 15)));
        assert_eq!(excel_date(0.0), None);
    }
}
