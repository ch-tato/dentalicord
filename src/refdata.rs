//! Reference code sets loaded from their official files (D-011, D-016, D-017).
//!
//! Each load records the dataset version and the file's SHA-256; loading the same file
//! again changes nothing. Loads run in one transaction as the owner role, so a failed
//! load (e.g. a shortlisted code missing from the file) leaves the tables as they were.
//! Admin edits to labels and shortlists survive a reload: the loader sets them only for
//! codes it inserts.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::Path;

use anyhow::{Context, bail, ensure};
use quick_xml::events::Event;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use crate::crypto::hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Icd10,
    Icd9cm,
    Regions,
    Odontogram,
    /// Indonesian labels for ICD codes (D-076); fills only labels not yet set.
    IcdLabels,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "icd10" => Kind::Icd10,
            "icd9cm" => Kind::Icd9cm,
            "regions" => Kind::Regions,
            "odontogram" => Kind::Odontogram,
            "icd-labels" => Kind::IcdLabels,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Icd10 => "icd10",
            Kind::Icd9cm => "icd9cm",
            Kind::Regions => "regions",
            Kind::Odontogram => "odontogram",
            Kind::IcdLabels => "icd-labels",
        }
    }
}

/// The odontogram codes transcribed from the Kemenkes 2014 book (DATA_MODEL §4).
pub const ODONTOGRAM_CSV: &str = include_str!("../assets/odontogram-codes.csv");
pub const ODONTOGRAM_VERSION: &str = "Kemenkes 2014";

/// ICD-10 dental shortlist (D-016): categories K00–K14 plus these codes.
pub const ICD10_SHORTLIST_EXTRA: &[&str] = &["S02.5", "S03.2", "Z01.2", "Z46.3", "Z46.4"];
/// ICD-9-CM dental shortlist (D-016): categories 23 and 24 plus these codes.
pub const ICD9CM_SHORTLIST_EXTRA: &[&str] = &[
    "96.54", "89.31", "87.11", "87.12", "99.97", "97.35", "93.55",
];

fn icd10_in_dental_range(code: &str) -> bool {
    code.get(..3).is_some_and(|c| ("K00"..="K14").contains(&c))
}

fn icd9cm_in_dental_range(code: &str) -> bool {
    code.starts_with("23.") || code.starts_with("24.")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadReport {
    pub kind: Kind,
    pub version: String,
    pub rows: usize,
    /// The same file was already loaded: nothing was written.
    pub unchanged: bool,
}

/// Reads a file, or the first entry with `ext` inside a `.zip`.
fn read_source(path: &Path, ext: &str) -> anyhow::Result<Vec<u8>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
        let names: Vec<String> = zip
            .file_names()
            .map(|n| n.map(|n| n.into_owned()))
            .collect::<Result<_, _>>()?;
        let name = names
            .iter()
            .filter(|n| n.to_ascii_lowercase().ends_with(ext))
            .min_by_key(|n| n.len())
            .with_context(|| format!("no *{ext} file in {}", path.display()))?;
        let mut out = vec![];
        zip.by_name(name)?.read_to_end(&mut out)?;
        return Ok(out);
    }
    Ok(bytes)
}

/// Latin-1 fallback for the older CMS text files.
fn to_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icd10Row {
    pub code: String,
    pub title: String,
    pub chapter: String,
    pub is_billable: bool,
}

/// Parses WHO ICD-10 ClaML: every `Class kind="category"` with its preferred English
/// label; the chapter is found through the `SuperClass` chain; a category without
/// subclasses is billable.
pub fn parse_icd10_claml(xml: &[u8]) -> anyhow::Result<Vec<Icd10Row>> {
    struct Class {
        kind: String,
        superclass: Option<String>,
        has_sub: bool,
        title: String,
    }
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = vec![];
    let mut classes: BTreeMap<String, Class> = BTreeMap::new();
    let mut current: Option<(String, Class)> = None;
    let mut in_preferred = false;
    let mut in_label = false;
    let attr =
        |e: &quick_xml::events::BytesStart<'_>, name: &str| -> anyhow::Result<Option<String>> {
            Ok(match e.try_get_attribute(name)? {
                Some(a) => Some(
                    a.normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                        .into_owned(),
                ),
                None => None,
            })
        };
    loop {
        let ev = reader.read_event_into(&mut buf)?;
        match &ev {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                "Class" => {
                    if let Some(code) = attr(e, "code")? {
                        current = Some((
                            code,
                            Class {
                                kind: attr(e, "kind")?.unwrap_or_default(),
                                superclass: None,
                                has_sub: false,
                                title: String::new(),
                            },
                        ));
                    }
                }
                "SuperClass" => {
                    if let Some((_, c)) = current.as_mut() {
                        c.superclass = attr(e, "code")?;
                    }
                }
                "SubClass" => {
                    if let Some((_, c)) = current.as_mut() {
                        c.has_sub = true;
                    }
                }
                "Rubric" => {
                    in_preferred = matches!(ev, Event::Start(_))
                        && attr(e, "kind")?.as_deref() == Some("preferred");
                }
                "Label" => in_label = in_preferred && matches!(ev, Event::Start(_)),
                _ => {}
            },
            Event::Text(t) if in_label => {
                if let Some((_, c)) = current.as_mut() {
                    c.title
                        .push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0));
                }
            }
            Event::GeneralRef(r) if in_label => {
                let s: &str = r;
                let ch = match s {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => r.resolve_char_ref()?,
                };
                if let (Some(ch), Some((_, c))) = (ch, current.as_mut()) {
                    c.title.push(ch);
                }
            }
            Event::End(e) => match e.name().as_ref() {
                "Label" => in_label = false,
                "Rubric" => in_preferred = false,
                "Class" => {
                    if let Some((code, c)) = current.take() {
                        classes.insert(code, c);
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    fn chapter_of(classes: &BTreeMap<String, Class>, code: &str) -> Option<String> {
        let mut code = code;
        for _ in 0..10 {
            let c = classes.get(code)?;
            if c.kind == "chapter" {
                return Some(code.to_owned());
            }
            code = c.superclass.as_deref()?;
        }
        None
    }
    let mut rows = vec![];
    for (code, c) in &classes {
        if c.kind != "category" {
            continue;
        }
        let title = c.title.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(!title.is_empty(), "ICD-10 {code} has no preferred label");
        rows.push(Icd10Row {
            code: code.clone(),
            title,
            chapter: chapter_of(&classes, code)
                .with_context(|| format!("ICD-10 {code} has no chapter"))?,
            is_billable: !c.has_sub,
        });
    }
    ensure!(
        !rows.is_empty(),
        "no ICD-10 categories found: is this a ClaML file?"
    );
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icd9Row {
    pub code: String,
    pub title: String,
    pub chapter: String,
}

/// ICD-9-CM procedure chapters by their two-digit range.
fn icd9cm_chapter(two: u32) -> &'static str {
    match two {
        0 => "00",
        1..=5 => "01-05",
        6..=7 => "06-07",
        8..=16 => "08-16",
        17 => "17",
        18..=20 => "18-20",
        21..=29 => "21-29",
        30..=34 => "30-34",
        35..=39 => "35-39",
        40..=41 => "40-41",
        42..=54 => "42-54",
        55..=59 => "55-59",
        60..=64 => "60-64",
        65..=71 => "65-71",
        72..=75 => "72-75",
        76..=84 => "76-84",
        85..=86 => "85-86",
        _ => "87-99",
    }
}

/// Parses the CMS `CMS32_DESC_LONG_SG.txt` list: `<code without dot> <title>` per line.
pub fn parse_icd9cm(text: &str) -> anyhow::Result<Vec<Icd9Row>> {
    let mut rows = vec![];
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let (raw, title) = line
            .split_once(' ')
            .with_context(|| format!("ICD-9-CM line {}: no title", i + 1))?;
        ensure!(
            (3..=4).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit()),
            "ICD-9-CM line {}: bad code",
            i + 1
        );
        let two: u32 = raw[..2].parse()?;
        rows.push(Icd9Row {
            code: format!("{}.{}", &raw[..2], &raw[2..]),
            title: title.trim().to_owned(),
            chapter: icd9cm_chapter(two).to_owned(),
        });
    }
    ensure!(!rows.is_empty(), "no ICD-9-CM codes found");
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionRow {
    pub code: String,
    pub name: String,
    pub level: &'static str,
    pub parent: Option<String>,
}

/// Parses `db/wilayah.sql` of cahyadsn/wilayah: tuples `('11.01.01.2001','Name')`.
/// The number of dot-separated parts gives the level; the parent is the code without
/// its last part.
pub fn parse_wilayah(sql: &str) -> anyhow::Result<Vec<RegionRow>> {
    let mut rows = vec![];
    for line in sql.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("('") else {
            continue;
        };
        let (code, rest) = rest.split_once("','").with_context(|| {
            format!(
                "bad region line: {}",
                line.chars().take(40).collect::<String>()
            )
        })?;
        let end = rest
            .rfind("')")
            .with_context(|| format!("bad region line for {code}"))?;
        let name = rest[..end].replace("''", "'");
        let parts = code.split('.').count();
        let level = match parts {
            1 => "province",
            2 => "regency",
            3 => "district",
            4 => "village",
            _ => bail!("bad region code {code}"),
        };
        ensure!(
            code.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
            "bad region code {code}"
        );
        rows.push(RegionRow {
            code: code.to_owned(),
            name,
            level,
            parent: code.rsplit_once('.').map(|(p, _)| p.to_owned()),
        });
    }
    ensure!(
        !rows.is_empty(),
        "no region rows found: is this db/wilayah.sql?"
    );
    // Parents first, for the foreign key.
    rows.sort_by_key(|r| r.code.split('.').count());
    Ok(rows)
}

/// The `note` line of the wilayah.sql header (names the decree).
pub fn wilayah_decree(sql: &str) -> Option<String> {
    sql.lines()
        .take(20)
        .find_map(|l| l.trim().strip_prefix("note"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToothCodeRow {
    pub code: String,
    pub group: String,
    pub label_id: String,
    pub label_en: String,
    pub takes_surfaces: bool,
    pub symbol: String,
    pub colour: Option<String>,
}

/// One CSV line, with double-quoted fields.
fn csv_fields(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// The two clinical code sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeSet {
    Icd10,
    Icd9cm,
}

impl CodeSet {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "icd10" => Some(CodeSet::Icd10),
            "icd9cm" => Some(CodeSet::Icd9cm),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            CodeSet::Icd10 => "icd10",
            CodeSet::Icd9cm => "icd9cm",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcdLabelRow {
    pub code_set: CodeSet,
    pub code: String,
    pub label: String,
}

/// `code_set,code,label_id[,…]` with a header row; extra columns (source, review notes)
/// are ignored.
pub fn parse_icd_labels(csv: &str) -> anyhow::Result<Vec<IcdLabelRow>> {
    let mut lines = csv.lines();
    let header = csv_fields(lines.next().context("empty labels file")?);
    let col = |name: &str| {
        header
            .iter()
            .position(|h| h.trim() == name)
            .with_context(|| format!("labels file has no {name} column"))
    };
    let (set_i, code_i, label_i) = (col("code_set")?, col("code")?, col("label_id")?);
    let mut rows = vec![];
    for (i, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let f = csv_fields(line);
        let get = |j: usize| f.get(j).map(|s| s.trim().to_owned()).unwrap_or_default();
        let code_set = CodeSet::parse(&get(set_i))
            .with_context(|| format!("labels line {}: unknown code set", i + 2))?;
        let (code, label) = (get(code_i), get(label_i));
        ensure!(
            !code.is_empty() && !label.is_empty(),
            "labels line {}: empty field",
            i + 2
        );
        ensure!(
            label.chars().count() <= 300,
            "labels line {}: label too long",
            i + 2
        );
        rows.push(IcdLabelRow {
            code_set,
            code,
            label,
        });
    }
    ensure!(!rows.is_empty(), "labels file has no rows");
    Ok(rows)
}

pub fn parse_odontogram(csv: &str) -> anyhow::Result<Vec<ToothCodeRow>> {
    let mut rows = vec![];
    for (i, line) in csv.lines().enumerate().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let f = csv_fields(line);
        ensure!(
            f.len() == 7,
            "odontogram line {}: {} fields",
            i + 1,
            f.len()
        );
        rows.push(ToothCodeRow {
            code: f[0].clone(),
            group: f[1].clone(),
            label_id: f[2].clone(),
            label_en: f[3].clone(),
            takes_surfaces: f[4] == "true",
            symbol: f[5].clone(),
            colour: Some(f[6].clone()).filter(|c| !c.is_empty()),
        });
    }
    Ok(rows)
}

/// Codes of the dental shortlist that must exist in `codes`; fails naming the missing ones.
fn check_shortlist<'a>(
    codes: impl Iterator<Item = &'a str> + Clone,
    in_range: fn(&str) -> bool,
    extra: &[&str],
    what: &str,
) -> anyhow::Result<()> {
    ensure!(
        codes.clone().any(in_range),
        "{what}: no code of the dental shortlist range found"
    );
    let have: std::collections::HashSet<&str> = codes.collect();
    let missing: Vec<&str> = extra
        .iter()
        .copied()
        .filter(|c| !have.contains(c))
        .collect();
    ensure!(
        missing.is_empty(),
        "{what}: shortlisted codes missing from the file: {missing:?}"
    );
    Ok(())
}

async fn already_loaded(
    conn: &mut PgConnection,
    kind: Kind,
    sha: &str,
    version: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM ref_dataset
             WHERE kind = $1 AND source_sha256 = $2 AND version = $3) AS "e!""#,
        kind.name(),
        sha,
        version
    )
    .fetch_one(conn)
    .await
}

async fn record_dataset(
    conn: &mut PgConnection,
    kind: Kind,
    sha: &str,
    version: &str,
    rows: usize,
) -> anyhow::Result<()> {
    sqlx::query!(
        r#"INSERT INTO ref_dataset (kind, version, source_sha256, row_count, loaded_at)
           VALUES ($1, $2, $3, $4, now())
           ON CONFLICT (kind) DO UPDATE SET version = $2, source_sha256 = $3,
               row_count = $4, loaded_at = now()"#,
        kind.name(),
        version,
        sha,
        i32::try_from(rows)?
    )
    .execute(conn)
    .await?;
    Ok(())
}

const CHUNK: usize = 5000;

/// Loads one dataset in the caller's transaction. `path` is ignored for the odontogram
/// codes, which are built in.
pub async fn load(
    conn: &mut PgConnection,
    kind: Kind,
    path: Option<&Path>,
    version: &str,
) -> anyhow::Result<LoadReport> {
    let bytes = match kind {
        Kind::Odontogram => ODONTOGRAM_CSV.as_bytes().to_vec(),
        _ => {
            let path = path.context("a source file is required")?;
            read_source(
                path,
                match kind {
                    Kind::Icd10 => ".xml",
                    Kind::Icd9cm => "_desc_long_sg.txt",
                    Kind::IcdLabels => ".csv",
                    _ => ".sql",
                },
            )?
        }
    };
    let sha = hex(&Sha256::digest(&bytes));
    let mut version = version.trim().to_owned();
    if kind == Kind::Regions
        && let Some(decree) = wilayah_decree(&to_text(&bytes))
        && !version.contains(&decree)
    {
        version = format!("{decree} @ {version}");
    }
    ensure!(!version.is_empty(), "a dataset version is required");
    if already_loaded(conn, kind, &sha, &version).await? {
        let rows = sqlx::query_scalar!(
            "SELECT row_count FROM ref_dataset WHERE kind = $1",
            kind.name()
        )
        .fetch_one(&mut *conn)
        .await?;
        return Ok(LoadReport {
            kind,
            version,
            rows: usize::try_from(rows)?,
            unchanged: true,
        });
    }

    let rows = match kind {
        Kind::Icd10 => {
            let rows = parse_icd10_claml(&bytes)?;
            check_shortlist(
                rows.iter().map(|r| r.code.as_str()),
                icd10_in_dental_range,
                ICD10_SHORTLIST_EXTRA,
                "ICD-10",
            )?;
            for chunk in rows.chunks(CHUNK) {
                let shortlist: Vec<bool> = chunk
                    .iter()
                    .map(|r| {
                        icd10_in_dental_range(&r.code)
                            || ICD10_SHORTLIST_EXTRA.contains(&r.code.as_str())
                    })
                    .collect();
                sqlx::query!(
                    r#"INSERT INTO icd10_code (code, title_en, chapter, is_billable,
                                              is_dental_shortlist, code_set_version)
                       SELECT c, t, ch, b, s, $6
                       FROM UNNEST($1::text[], $2::text[], $3::text[], $4::bool[], $5::bool[])
                            AS x(c, t, ch, b, s)
                       ON CONFLICT (code) DO UPDATE SET title_en = EXCLUDED.title_en,
                           chapter = EXCLUDED.chapter, is_billable = EXCLUDED.is_billable,
                           code_set_version = EXCLUDED.code_set_version"#,
                    &chunk.iter().map(|r| r.code.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.title.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.chapter.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.is_billable).collect::<Vec<_>>(),
                    &shortlist,
                    version
                )
                .execute(&mut *conn)
                .await?;
            }
            rows.len()
        }
        Kind::Icd9cm => {
            let rows = parse_icd9cm(&to_text(&bytes))?;
            check_shortlist(
                rows.iter().map(|r| r.code.as_str()),
                icd9cm_in_dental_range,
                ICD9CM_SHORTLIST_EXTRA,
                "ICD-9-CM",
            )?;
            for chunk in rows.chunks(CHUNK) {
                let shortlist: Vec<bool> = chunk
                    .iter()
                    .map(|r| {
                        icd9cm_in_dental_range(&r.code)
                            || ICD9CM_SHORTLIST_EXTRA.contains(&r.code.as_str())
                    })
                    .collect();
                sqlx::query!(
                    r#"INSERT INTO icd9cm_code (code, title_en, chapter, is_dental_shortlist,
                                               code_set_version)
                       SELECT c, t, ch, s, $5
                       FROM UNNEST($1::text[], $2::text[], $3::text[], $4::bool[]) AS x(c, t, ch, s)
                       ON CONFLICT (code) DO UPDATE SET title_en = EXCLUDED.title_en,
                           chapter = EXCLUDED.chapter, code_set_version = EXCLUDED.code_set_version"#,
                    &chunk.iter().map(|r| r.code.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.title.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.chapter.clone()).collect::<Vec<_>>(),
                    &shortlist,
                    version
                )
                .execute(&mut *conn)
                .await?;
            }
            rows.len()
        }
        Kind::Regions => {
            let rows = parse_wilayah(&to_text(&bytes))?;
            for chunk in rows.chunks(CHUNK) {
                sqlx::query!(
                    r#"INSERT INTO region (code, name, level, parent_code, dataset_version)
                       SELECT c, n, l::region_level, p, $5
                       FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[]) AS x(c, n, l, p)
                       ON CONFLICT (code) DO UPDATE SET name = EXCLUDED.name,
                           level = EXCLUDED.level, parent_code = EXCLUDED.parent_code,
                           dataset_version = EXCLUDED.dataset_version"#,
                    &chunk.iter().map(|r| r.code.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
                    &chunk.iter().map(|r| r.level.to_owned()).collect::<Vec<_>>(),
                    &chunk
                        .iter()
                        .map(|r| r.parent.clone())
                        .collect::<Vec<Option<String>>>() as _,
                    version
                )
                .execute(&mut *conn)
                .await?;
            }
            rows.len()
        }
        Kind::Odontogram => {
            let rows = parse_odontogram(ODONTOGRAM_CSV)?;
            let by_code: HashMap<&str, &ToothCodeRow> =
                rows.iter().map(|r| (r.code.as_str(), r)).collect();
            ensure!(by_code.len() == rows.len(), "duplicate odontogram code");
            for r in &rows {
                sqlx::query!(
                    r#"INSERT INTO tooth_condition_code (code, code_group, label_id, label_en,
                                                         takes_surfaces, symbol, colour, version)
                       VALUES ($1, $2::text::tooth_code_group, $3, $4, $5, $6, $7, $8)
                       ON CONFLICT (code) DO UPDATE SET code_group = EXCLUDED.code_group,
                           label_id = EXCLUDED.label_id, label_en = EXCLUDED.label_en,
                           takes_surfaces = EXCLUDED.takes_surfaces, symbol = EXCLUDED.symbol,
                           colour = EXCLUDED.colour, version = EXCLUDED.version"#,
                    r.code,
                    r.group,
                    r.label_id,
                    r.label_en,
                    r.takes_surfaces,
                    r.symbol,
                    r.colour,
                    version
                )
                .execute(&mut *conn)
                .await?;
            }
            rows.len()
        }
        Kind::IcdLabels => {
            let rows = parse_icd_labels(&to_text(&bytes))?;
            let (ten, nine): (Vec<&IcdLabelRow>, Vec<&IcdLabelRow>) =
                rows.iter().partition(|r| r.code_set == CodeSet::Icd10);
            for (set, list) in [(CodeSet::Icd10, ten), (CodeSet::Icd9cm, nine)] {
                let codes: Vec<String> = list.iter().map(|r| r.code.clone()).collect();
                let labels: Vec<String> = list.iter().map(|r| r.label.clone()).collect();
                // Every code must exist before anything is written.
                let missing: Vec<String> = match set {
                    CodeSet::Icd10 => {
                        sqlx::query_scalar!(
                            r#"SELECT c AS "c!" FROM UNNEST($1::text[]) AS x(c)
                           WHERE NOT EXISTS (SELECT FROM icd10_code WHERE code = c)"#,
                            &codes
                        )
                        .fetch_all(&mut *conn)
                        .await?
                    }
                    CodeSet::Icd9cm => {
                        sqlx::query_scalar!(
                            r#"SELECT c AS "c!" FROM UNNEST($1::text[]) AS x(c)
                           WHERE NOT EXISTS (SELECT FROM icd9cm_code WHERE code = c)"#,
                            &codes
                        )
                        .fetch_all(&mut *conn)
                        .await?
                    }
                };
                ensure!(
                    missing.is_empty(),
                    "{} codes not loaded: {}",
                    set.name(),
                    missing.join(", ")
                );
                // A label already set (e.g. edited by Admin) is kept; listed codes join
                // the dental shortlist.
                match set {
                    CodeSet::Icd10 => {
                        sqlx::query!(
                            r#"UPDATE icd10_code SET label_id = COALESCE(label_id, x.l),
                               is_dental_shortlist = true
                           FROM UNNEST($1::text[], $2::text[]) AS x(c, l) WHERE code = x.c"#,
                            &codes,
                            &labels
                        )
                        .execute(&mut *conn)
                        .await?
                    }
                    CodeSet::Icd9cm => {
                        sqlx::query!(
                            r#"UPDATE icd9cm_code SET label_id = COALESCE(label_id, x.l),
                               is_dental_shortlist = true
                           FROM UNNEST($1::text[], $2::text[]) AS x(c, l) WHERE code = x.c"#,
                            &codes,
                            &labels
                        )
                        .execute(&mut *conn)
                        .await?
                    }
                };
            }
            rows.len()
        }
    };
    record_dataset(conn, kind, &sha, &version, rows).await?;
    Ok(LoadReport {
        kind,
        version,
        rows,
        unchanged: false,
    })
}

/// Loaded datasets for the settings screen: (kind, version, rows, loaded at).
pub async fn datasets(
    pool: &sqlx::PgPool,
) -> Result<Vec<(String, String, i32, time::OffsetDateTime)>, sqlx::Error> {
    let rows =
        sqlx::query!("SELECT kind, version, row_count, loaded_at FROM ref_dataset ORDER BY kind")
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.kind, r.version, r.row_count, r.loaded_at))
        .collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn wilayah_tuples_and_levels() {
        let sql = "/*\nnote     : Data Kode Wilayah sesuai Kepmendagri X\n*/\nINSERT INTO wilayah (kode, nama)\nVALUES\n('11.01','Kabupaten A'),\n('11','Aceh'),\n('11.01.01','Bakongan'),\n('11.01.01.2018','Pasi Kuala Ba''u');\n";
        let rows = parse_wilayah(sql).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].code, "11");
        assert_eq!(rows[0].parent, None);
        let v = rows.iter().find(|r| r.level == "village").unwrap();
        assert_eq!(v.name, "Pasi Kuala Ba'u");
        assert_eq!(v.parent.as_deref(), Some("11.01.01"));
        assert_eq!(
            wilayah_decree(sql).as_deref(),
            Some("Data Kode Wilayah sesuai Kepmendagri X")
        );
    }

    #[test]
    fn icd9cm_codes_get_their_dot() {
        let rows = parse_icd9cm("0001 Therapeutic ultrasound\n2301 Extraction of deciduous tooth\n966 Enteral infusion\n").unwrap();
        assert_eq!(rows[1].code, "23.01");
        assert_eq!(rows[1].chapter, "21-29");
        assert_eq!(rows[2].code, "96.6");
        assert!(parse_icd9cm("x Bad\n").is_err());
    }

    #[test]
    fn claml_categories_chapters_and_billable() {
        let xml = br#"<?xml version="1.0"?><ClaML>
          <Class code="XI" kind="chapter"><Rubric kind="preferred"><Label xml:lang="en">Digestive</Label></Rubric></Class>
          <Class code="K00-K14" kind="block"><SuperClass code="XI"/></Class>
          <Class code="K02" kind="category"><SuperClass code="K00-K14"/><SubClass code="K02.1"/>
            <Rubric kind="preferred"><Label xml:lang="en">Dental caries</Label></Rubric>
            <Rubric kind="inclusion"><Label xml:lang="en">Not this</Label></Rubric></Class>
          <Class code="K02.1" kind="category"><SuperClass code="K02"/>
            <Rubric kind="preferred"><Label xml:lang="en">Caries of dentine &amp; <Reference>x</Reference></Label></Rubric></Class>
        </ClaML>"#;
        let rows = parse_icd10_claml(xml).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Dental caries");
        assert!(!rows[0].is_billable);
        assert_eq!(rows[1].title, "Caries of dentine & x");
        assert!(rows[1].is_billable);
        assert_eq!(rows[1].chapter, "XI");
    }

    #[test]
    fn odontogram_seed_has_the_book_codes() {
        let rows = parse_odontogram(ODONTOGRAM_CSV).unwrap();
        assert_eq!(rows.len(), 33);
        let car = rows.iter().find(|r| r.code == "car").unwrap();
        assert!(car.takes_surfaces);
        assert_eq!(rows[0].label_id, "Gigi sehat, normal, tanpa kelainan");
    }

    #[test]
    fn shortlist_ranges() {
        assert!(icd10_in_dental_range("K14.9") && icd10_in_dental_range("K00"));
        assert!(!icd10_in_dental_range("K15") && !icd10_in_dental_range("J99"));
        assert!(icd9cm_in_dental_range("24.4") && !icd9cm_in_dental_range("25.0"));
    }
}
