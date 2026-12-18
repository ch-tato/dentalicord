//! Phase A register import (DATA_MIGRATION.md §2, §4 rules P-01–P-13, §6).
//!
//! Reads `DATA PASIEN` read-only (no macro runs), classifies every row, and writes an
//! issue report naming sheet, row, field, rule and severity: never a cell value. The
//! apply step ([`apply`]) creates the patients; it is idempotent (see `import_row`).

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
    /// Each row's values and what the import does with it. Memory only.
    records: Vec<(Record, Fate)>,
}

/// One row's values for the apply step. No `Debug`: holds identifiers in plaintext.
struct Record {
    row: usize,
    /// SHA-256 over the row's cells: identifies the row across runs.
    hash: String,
    raw_id: String,
    number: Option<u32>,
    pronoun: Option<&'static str>,
    name: String,
    sex: Option<&'static str>,
    insurance: Option<&'static str>,
    head_of_family: Option<String>,
    address: Option<String>,
    occupation: Option<String>,
    registered: Option<Date>,
    dob: Option<Date>,
    dob_estimated: bool,
    phone: Option<String>,
    nik: Option<String>,
    bpjs: Option<String>,
    faskes: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Imported; with `keep_number` under its own legacy number, else under a new one.
    Import {
        keep_number: bool,
    },
    /// Same patient as the row at this index in `records`.
    Merged {
        into: usize,
    },
    Rejected,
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
    rec: Record,
}

fn present(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty() && s != "-").then(|| s.to_owned())
}

fn row_hash(cells: &[Data]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for c in 0..=12 {
        h.update(text(cells.get(c).unwrap_or(&Data::Empty)).as_bytes());
        h.update([0x1f]);
    }
    crate::crypto::hex(&h.finalize())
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
        let sex_code = match sex.chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('L') => Some("L"),
            Some('P') => Some("P"),
            _ => None,
        };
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
        let (mut nik, mut bpjs) = (None, None);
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
                        bpjs = Some(d.clone());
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
                    nik = Some(first.clone());
                    counts.with_nik += 1;
                } else if digits_only && first.len() == 13 {
                    counts.with_bpjs += 1;
                    bpjs = Some(first.clone());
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
        let rec = Record {
            row,
            hash: row_hash(cells),
            raw_id: text(cell(2)),
            number,
            pronoun: pronoun.flatten(),
            name: name.clone(),
            sex: sex_code,
            insurance: if is_bpjs {
                Some("BPJS")
            } else if status.contains("UMUM") {
                Some("UMUM")
            } else {
                None
            },
            head_of_family: present(&text(cell(6))),
            address: present(&address),
            occupation: present(&occupation),
            registered,
            dob,
            dob_estimated: dob.is_some() && !matches!(cell(9), Data::DateTime(_)),
            phone: (phone.len() >= 9).then(|| phone.clone()),
            nik,
            bpjs,
            faskes: if is_bpjs { present(&faskes) } else { None },
        };
        parsed.push(Parsed {
            row,
            seq,
            number,
            name_key: norm_key(&name),
            dob,
            age_key,
            address_key: norm_key(&address),
            worst,
            rec,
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
    let mut merged: Vec<Option<usize>> = vec![None; parsed.len()];
    let mut renumbered = vec![false; parsed.len()];
    let mut dup_review = vec![false; parsed.len()];
    for idxs in by_number.values().filter(|v| v.len() > 1) {
        let first = idxs[0];
        for &other in &idxs[1..] {
            let (a, b) = (&parsed[first], &parsed[other]);
            let same = a.name_key == b.name_key
                && a.address_key == b.address_key
                && (a.dob == b.dob || (!a.age_key.is_empty() && a.age_key == b.age_key));
            if same {
                merged[other] = Some(first);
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
                renumbered[other] = true;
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

    let mut fates = vec![Fate::Rejected; parsed.len()];
    for (idx, p) in parsed.iter().enumerate() {
        if let Some(into) = merged[idx] {
            counts.merged_duplicates += 1;
            fates[idx] = Fate::Merged { into };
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
                fates[idx] = Fate::Import {
                    keep_number: p.number.is_some() && !renumbered[idx],
                };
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
    // A merged row points at its first row; that row cannot itself be merged.
    let records = parsed.into_iter().map(|p| p.rec).zip(fates).collect();
    Report {
        counts,
        issues,
        records,
    }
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

/// What an apply run did. `source_rows = imported + already_imported + changed +
/// rejected + merged_duplicates` (DATA_MIGRATION.md §6).
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ApplyCounts {
    pub source_rows: usize,
    pub imported: usize,
    /// Under their own legacy number.
    pub kept_number: usize,
    /// Under a new number (invalid or duplicate legacy number, or number already taken).
    pub new_number: usize,
    /// Imported by an earlier run, unchanged since: skipped.
    pub already_imported: usize,
    /// The legacy number was imported earlier from a row that has changed since: not
    /// imported again (the app is the source of truth after import), reported.
    pub changed: usize,
    pub rejected: usize,
    pub merged_duplicates: usize,
    pub patient_no_next: i32,
}

pub struct Applied {
    pub run_id: i64,
    pub counts: ApplyCounts,
}

fn wib_midnight(d: Date) -> time::OffsetDateTime {
    d.midnight().assume_offset(crate::jobs::WIB)
}

/// Creates the patients of an analysed register in one transaction (owner role):
/// rows imported by an earlier run are skipped, changed rows are reported, merged
/// duplicates point at their first row's patient. Every patient gets `needs_completion`,
/// its raw legacy number, the registration date as `created_at`, a `create` audit entry
/// and a `patient_upserted` outbox event. `patient_no_next` becomes at least the highest
/// valid legacy number + 1. The run, its issues and its rows are stored.
pub async fn apply(
    conn: &mut sqlx::PgConnection,
    keys: &crate::crypto::Keyring,
    report: &Report,
    source_file: &str,
    source_hash: &str,
) -> anyhow::Result<Applied> {
    use crate::audit::{self, AuditAction, AuditEntry};
    use crate::patients::identity::{
        BPJS_DOMAIN, NIK_DOMAIN, PHONE_DOMAIN, normalize_digits, normalize_phone_index, seal_one,
    };

    // The import tables belong to the owner role only, so their queries are checked at
    // run time rather than against the runtime role at build time.
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let run_id: i64 = sqlx::query_scalar(
        r#"INSERT INTO import_run (source_file, source_hash, mode)
           VALUES ($1, $2, 'apply') RETURNING id"#,
    )
    .bind(source_file)
    .bind(source_hash)
    .fetch_one(&mut *tx)
    .await?;

    // Rows imported by earlier runs (read before this run adds any).
    let earlier: Vec<(String, Option<i32>, i64)> =
        sqlx::query_as("SELECT row_hash, legacy_no, patient_id FROM import_row WHERE sheet = $1")
            .bind(SHEET)
            .fetch_all(&mut *tx)
            .await?;
    let by_hash: HashMap<&str, i64> = earlier.iter().map(|(h, _, p)| (h.as_str(), *p)).collect();
    let by_number: HashMap<i32, i64> = earlier
        .iter()
        .filter_map(|(_, n, p)| n.map(|n| (n, *p)))
        .collect();

    let mut c = ApplyCounts {
        source_rows: report.counts.source_rows,
        ..ApplyCounts::default()
    };
    let mut extra: Vec<Issue> = vec![];
    // Patient of each record (index into `report.records`).
    let mut patient_of: Vec<Option<i64>> = vec![None; report.records.len()];
    // Records that still need a number, in sheet order.
    let mut pending: Vec<usize> = vec![];

    let mut created: Vec<(usize, i64)> = vec![];
    for (idx, (rec, fate)) in report.records.iter().enumerate() {
        match fate {
            Fate::Rejected => c.rejected += 1,
            Fate::Merged { .. } => c.merged_duplicates += 1,
            Fate::Import { keep_number } => {
                if let Some(&pid) = by_hash.get(rec.hash.as_str()) {
                    c.already_imported += 1;
                    patient_of[idx] = Some(pid);
                    continue;
                }
                let legacy = rec.number.and_then(|n| i32::try_from(n).ok());
                if let Some(&pid) = legacy.and_then(|n| by_number.get(&n)) {
                    c.changed += 1;
                    patient_of[idx] = Some(pid);
                    extra.push(Issue {
                        row: rec.row,
                        field: "row",
                        rule: "D-006",
                        severity: Severity::NeedsReview,
                        code: "source_row_changed_since_import",
                    });
                    continue;
                }
                let number = match (keep_number, legacy) {
                    (true, Some(n)) => {
                        let taken = sqlx::query_scalar!(
                            r#"SELECT EXISTS (SELECT FROM patient WHERE patient_no = $1) AS "e!""#,
                            format!("P_{n}")
                        )
                        .fetch_one(&mut *tx)
                        .await?;
                        if taken {
                            extra.push(Issue {
                                row: rec.row,
                                field: "id_pasien",
                                rule: "P-02",
                                severity: Severity::NeedsReview,
                                code: "number_taken_renumbered",
                            });
                            None
                        } else {
                            Some(n)
                        }
                    }
                    _ => None,
                };
                match number {
                    Some(n) => {
                        let pid = insert_patient(&mut tx, keys, rec, &format!("P_{n}")).await?;
                        patient_of[idx] = Some(pid);
                        created.push((idx, pid));
                        c.kept_number += 1;
                    }
                    None => pending.push(idx),
                }
            }
        }
    }

    // D-007: the next number follows the highest valid legacy number.
    let floor = i32::try_from(report.counts.highest_valid_legacy_no)?.saturating_add(1);
    sqlx::query!(
        "UPDATE practice_settings SET patient_no_next = GREATEST(patient_no_next, $1) WHERE id = 1",
        floor
    )
    .execute(&mut *tx)
    .await?;
    for idx in pending {
        let rec = &report.records[idx].0;
        let mut n: i32 = sqlx::query_scalar!(
            "SELECT patient_no_next FROM practice_settings WHERE id = 1 FOR UPDATE"
        )
        .fetch_one(&mut *tx)
        .await?;
        loop {
            let taken = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT FROM patient WHERE patient_no = $1) AS "e!""#,
                format!("P_{n}")
            )
            .fetch_one(&mut *tx)
            .await?;
            if !taken {
                break;
            }
            n = n.checked_add(1).context("patient number overflow")?;
        }
        sqlx::query!(
            "UPDATE practice_settings SET patient_no_next = $1 WHERE id = 1",
            n.checked_add(1).context("patient number overflow")?
        )
        .execute(&mut *tx)
        .await?;
        let pid = insert_patient(&mut tx, keys, rec, &format!("P_{n}")).await?;
        patient_of[idx] = Some(pid);
        created.push((idx, pid));
        c.new_number += 1;
    }
    c.imported = c.kept_number + c.new_number;

    // Merged duplicates belong to their first row's patient.
    for (idx, (_, fate)) in report.records.iter().enumerate() {
        if let Fate::Merged { into } = fate {
            patient_of[idx] = patient_of[*into];
        }
    }

    // Remember every newly handled row (imported or merged into an imported one).
    for (idx, (rec, fate)) in report.records.iter().enumerate() {
        let new = match fate {
            Fate::Import { .. } => created.iter().any(|(i, _)| *i == idx),
            Fate::Merged { .. } => !by_hash.contains_key(rec.hash.as_str()),
            Fate::Rejected => false,
        };
        if let (true, Some(pid)) = (new, patient_of[idx]) {
            sqlx::query(
                r#"INSERT INTO import_row (sheet, row_hash, legacy_no, patient_id, import_run_id)
                   VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING"#,
            )
            .bind(SHEET)
            .bind(&rec.hash)
            .bind(rec.number.and_then(|n| i32::try_from(n).ok()))
            .bind(pid)
            .bind(run_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    // Issues, linked to the patient their row became.
    let row_patient: HashMap<usize, i64> = report
        .records
        .iter()
        .zip(&patient_of)
        .filter_map(|((r, _), p)| p.map(|p| (r.row, p)))
        .collect();
    for i in report.issues.iter().chain(&extra) {
        sqlx::query(
            r#"INSERT INTO import_issue (import_run_id, sheet, row_no, field, rule, severity,
                                         code, patient_id)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(run_id)
        .bind(SHEET)
        .bind(i32::try_from(i.row)?)
        .bind(i.field)
        .bind(i.rule)
        .bind(i.severity.code())
        .bind(i.code)
        .bind(row_patient.get(&i.row).copied())
        .execute(&mut *tx)
        .await?;
    }

    for (_, pid) in &created {
        let mut e = AuditEntry::new(AuditAction::Create)
            .entity("patient", Some(*pid))
            .reason("register import");
        e.patient_id = Some(*pid);
        audit::record(&mut tx, &e).await?;
        crate::outbox::record(&mut tx, crate::outbox::OutboxEvent::PatientUpserted, *pid).await?;
    }

    c.patient_no_next =
        sqlx::query_scalar!("SELECT patient_no_next FROM practice_settings WHERE id = 1")
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("UPDATE import_run SET finished_at = now(), counts = $2 WHERE id = $1")
        .bind(run_id)
        .bind(serde_json::to_value(&c)?)
        .execute(&mut *tx)
        .await?;
    let mut e = AuditEntry::new(AuditAction::Import)
        .entity("import_run", Some(run_id))
        .reason(&format!(
            "register import: {} imported, {} already imported, {} changed",
            c.imported, c.already_imported, c.changed
        ));
    e.changed_fields = Some(vec!["patient".to_owned()]);
    audit::record(&mut tx, &e).await?;
    tx.commit().await?;
    return Ok(Applied { run_id, counts: c });

    async fn insert_patient(
        tx: &mut sqlx::PgConnection,
        keys: &crate::crypto::Keyring,
        r: &Record,
        patient_no: &str,
    ) -> anyhow::Result<i64> {
        let created_at = r.registered.map(wib_midnight);
        let pid = sqlx::query_scalar!(
            r#"INSERT INTO patient (patient_no, legacy_patient_no, needs_completion, created_at)
               VALUES ($1, $2, true, COALESCE($3, now())) RETURNING id"#,
            patient_no,
            (!r.raw_id.is_empty()).then_some(r.raw_id.as_str()),
            created_at
        )
        .fetch_one(&mut *tx)
        .await?;
        let split = |x: Option<(Vec<u8>, Vec<u8>)>| match x {
            Some((a, b)) => (Some(a), Some(b)),
            None => (None, None),
        };
        let (nik_enc, nik_bidx) = split(
            r.nik
                .as_deref()
                .map(|v| seal_one(keys, "nik_enc", NIK_DOMAIN, v, normalize_digits)),
        );
        let (bpjs_enc, bpjs_bidx) = split(
            r.bpjs
                .as_deref()
                .map(|v| seal_one(keys, "bpjs_no_enc", BPJS_DOMAIN, v, normalize_digits)),
        );
        let (phone_enc, phone_bidx) = split(
            r.phone
                .as_deref()
                .map(|v| seal_one(keys, "phone_enc", PHONE_DOMAIN, v, normalize_phone_index)),
        );
        let vid = sqlx::query_scalar::<_, i64>(
            r#"INSERT INTO patient_version (
                   patient_id, version_no, change_kind, nik_enc, nik_bidx, bpjs_no_enc,
                   bpjs_no_bidx, bpjs_faskes_name, pronoun, full_name, sex, insurance_status,
                   dob, dob_is_estimated, occupation, addr_street, head_of_family_name,
                   phone_enc, phone_bidx)
               VALUES ($1, 1, 'create', $2, $3, $4, $5, $6, $7::text::pronoun, $8,
                       $9::text::sex, $10::text::insurance_status, $11, $12, $13, $14, $15,
                       $16, $17)
               RETURNING id"#,
        )
        .bind(pid)
        .bind(nik_enc)
        .bind(nik_bidx)
        .bind(bpjs_enc)
        .bind(bpjs_bidx)
        .bind(r.faskes.as_deref())
        .bind(r.pronoun)
        .bind(r.name.as_str())
        .bind(r.sex)
        .bind(r.insurance)
        .bind(r.dob)
        .bind(r.dob_estimated)
        .bind(r.occupation.as_deref())
        .bind(r.address.as_deref())
        .bind(r.head_of_family.as_deref())
        .bind(phone_enc)
        .bind(phone_bidx)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE patient SET current_version_id = $2 WHERE id = $1",
            pid,
            vid
        )
        .execute(&mut *tx)
        .await?;
        Ok(pid)
    }
}

/// SHA-256 of a file, hex.
pub fn file_hash(path: &Path) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    Ok(crate::crypto::hex(&Sha256::digest(std::fs::read(path)?)))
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
