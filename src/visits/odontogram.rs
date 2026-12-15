//! The odontogram per visit (ODO-01–04, D-017, D-075).
//!
//! A revision stores only the teeth changed in it, each with its full state. The patient's
//! current chart takes, per tooth, the latest finalized visit that charted it.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::VisitHead;
use super::teeth::{is_fdi, normalize_surfaces};
use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};

pub const MAX_ENTRIES: usize = 10;
pub const MAX_NOTE: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "tooth_arrow", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Arrow {
    Left,
    Right,
    RotateLeft,
    RotateRight,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub surfaces: Option<String>,
    pub code: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToothState {
    #[serde(default)]
    pub has_caries: Option<bool>,
    #[serde(default)]
    pub has_calculus: Option<bool>,
    #[serde(default)]
    pub arrow: Option<Arrow>,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// A code of the 2014 book, for the component (labels per language come from the table).
#[derive(Debug, Clone, Serialize)]
pub struct Code {
    pub code: String,
    pub group: String,
    pub label_id: String,
    pub label_en: String,
    pub takes_surfaces: bool,
    pub symbol: String,
    pub colour: Option<String>,
}

pub async fn codes(conn: &mut PgConnection) -> anyhow::Result<Vec<Code>> {
    Ok(sqlx::query_as!(
        Code,
        r#"SELECT code, code_group::text AS "group!", label_id, label_en, takes_surfaces, symbol,
                  colour
           FROM tooth_condition_code
           ORDER BY array_position(ARRAY['condition','material','restoration','prosthesis'],
                                   code_group::text), code"#
    )
    .fetch_all(conn)
    .await?)
}

/// The book's notation (p. 13–14): surfaces in capitals before the code, codes joined
/// with `-`, extra text in quotes. Rows (`O`, cof), (–, rct) give `O cof-rct`.
pub fn notation(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|e| {
            let mut s = match &e.surfaces {
                Some(sf) => format!("{sf} {}", e.code),
                None => e.code.clone(),
            };
            if let Some(n) = &e.note {
                s.push_str(&format!(" \"{n}\""));
            }
            s
        })
        .collect::<Vec<_>>()
        .join("-")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToothError {
    NotFdi,
    UnknownCode,
    NeedsSurfaces,
    NoSurfaces,
    BadSurfaces,
    NoteTooLong,
    TooManyEntries,
}

impl ToothError {
    pub fn message_id(self) -> &'static str {
        match self {
            ToothError::NotFdi => "odo-error-tooth",
            ToothError::UnknownCode => "odo-error-code",
            ToothError::NeedsSurfaces => "odo-error-needs-surfaces",
            ToothError::NoSurfaces => "odo-error-no-surfaces",
            ToothError::BadSurfaces => "odo-error-surfaces",
            ToothError::NoteTooLong => "odo-error-note",
            ToothError::TooManyEntries => "odo-error-too-many",
        }
    }
}

/// Checks a tooth state against the code table and returns it normalized (surfaces in
/// book order, blank notes dropped).
pub fn validate(tooth: i16, state: &ToothState, codes: &[Code]) -> Result<ToothState, ToothError> {
    if !is_fdi(tooth) {
        return Err(ToothError::NotFdi);
    }
    if state.entries.len() > MAX_ENTRIES {
        return Err(ToothError::TooManyEntries);
    }
    let by_code: HashMap<&str, &Code> = codes.iter().map(|c| (c.code.as_str(), c)).collect();
    let mut entries = Vec::with_capacity(state.entries.len());
    for e in &state.entries {
        let code = by_code
            .get(e.code.as_str())
            .ok_or(ToothError::UnknownCode)?;
        let surfaces = normalize_surfaces(e.surfaces.as_deref().unwrap_or(""))
            .map_err(|_| ToothError::BadSurfaces)?;
        match (code.takes_surfaces, &surfaces) {
            (true, None) => return Err(ToothError::NeedsSurfaces),
            (false, Some(_)) => return Err(ToothError::NoSurfaces),
            _ => {}
        }
        let note = e.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
        if note.is_some_and(|n| n.chars().count() > MAX_NOTE || n.contains('"')) {
            return Err(ToothError::NoteTooLong);
        }
        entries.push(Entry {
            surfaces,
            code: code.code.clone(),
            note: note.map(str::to_owned),
        });
    }
    Ok(ToothState {
        has_caries: state.has_caries,
        has_calculus: state.has_calculus,
        arrow: state.arrow,
        entries,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTooth {
    Saved(ToothState),
    Finalized,
    Invalid(ToothError),
}

fn entry(actor: &User, client: &ClientInfo, head: &VisitHead, tooth: i16) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(AuditAction::Update))
        .entity("odontogram_tooth", Some(head.revision_id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(head.patient_id);
    e.changed_fields = Some(vec![format!("tooth_{tooth}")]);
    e
}

/// Stores a tooth's full state in the draft (replacing this visit's earlier state of it).
pub async fn save_tooth(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    tooth: i16,
    state: &ToothState,
) -> anyhow::Result<SaveTooth> {
    if !head.is_draft() {
        return Ok(SaveTooth::Finalized);
    }
    let all = codes(conn).await?;
    let state = match validate(tooth, state, &all) {
        Ok(s) => s,
        Err(e) => return Ok(SaveTooth::Invalid(e)),
    };
    sqlx::query!(
        "DELETE FROM odontogram_tooth WHERE revision_id = $1 AND tooth_fdi = $2",
        head.revision_id,
        tooth
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO odontogram_tooth (revision_id, tooth_fdi, has_caries, has_calculus, arrow)
           VALUES ($1, $2, $3, $4, $5)"#,
        head.revision_id,
        tooth,
        state.has_caries,
        state.has_calculus,
        state.arrow as Option<Arrow>
    )
    .execute(&mut *conn)
    .await?;
    for (i, e) in state.entries.iter().enumerate() {
        sqlx::query!(
            r#"INSERT INTO odontogram_entry (revision_id, tooth_fdi, seq, surfaces,
                                             condition_code, note)
               VALUES ($1, $2, $3, $4, $5, $6)"#,
            head.revision_id,
            tooth,
            i16::try_from(i + 1)?,
            e.surfaces,
            e.code,
            e.note
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "UPDATE visit_revision SET updated_at = now(), updated_by = $2 WHERE id = $1",
        head.revision_id,
        actor.id
    )
    .execute(&mut *conn)
    .await?;
    audit::record(conn, &entry(actor, client, head, tooth)).await?;
    Ok(SaveTooth::Saved(state))
}

/// Drops this visit's state of a tooth, so it shows its earlier state again.
/// False when the visit had not charted it.
pub async fn reset_tooth(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    tooth: i16,
) -> anyhow::Result<Option<bool>> {
    if !head.is_draft() {
        return Ok(None);
    }
    let n = sqlx::query!(
        "DELETE FROM odontogram_tooth WHERE revision_id = $1 AND tooth_fdi = $2",
        head.revision_id,
        tooth
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n > 0 {
        audit::record(conn, &entry(actor, client, head, tooth)).await?;
    }
    Ok(Some(n > 0))
}

/// Teeth states of the given revisions, keyed by (revision, tooth).
pub(crate) async fn states(
    conn: &mut PgConnection,
    revisions: &[i64],
) -> anyhow::Result<HashMap<(i64, i16), ToothState>> {
    let teeth = sqlx::query!(
        r#"SELECT revision_id, tooth_fdi AS "tooth_fdi!: i16", has_caries, has_calculus,
                  arrow AS "arrow: Arrow"
           FROM odontogram_tooth WHERE revision_id = ANY($1)"#,
        revisions
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out: HashMap<(i64, i16), ToothState> = teeth
        .into_iter()
        .map(|t| {
            (
                (t.revision_id, t.tooth_fdi),
                ToothState {
                    has_caries: t.has_caries,
                    has_calculus: t.has_calculus,
                    arrow: t.arrow,
                    entries: vec![],
                },
            )
        })
        .collect();
    let entries = sqlx::query!(
        r#"SELECT revision_id, tooth_fdi AS "tooth_fdi!: i16", surfaces::text, condition_code, note
           FROM odontogram_entry WHERE revision_id = ANY($1)
           ORDER BY revision_id, tooth_fdi, seq"#,
        revisions
    )
    .fetch_all(&mut *conn)
    .await?;
    for e in entries {
        if let Some(s) = out.get_mut(&(e.revision_id, e.tooth_fdi)) {
            s.entries.push(Entry {
                surfaces: e.surfaces,
                code: e.condition_code,
                note: e.note,
            });
        }
    }
    Ok(out)
}

/// Where a tooth's shown state comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Charted in this visit.
    Visit,
    /// From an earlier finalized visit.
    Earlier,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChartTooth {
    pub tooth: i16,
    pub source: Source,
    pub visit_no: Option<i64>,
    #[serde(skip)]
    pub visit_at: Option<OffsetDateTime>,
    /// `dd-mm-yyyy` of the earlier visit (WIB).
    pub date: Option<String>,
    pub notation: String,
    pub state: ToothState,
}

fn date_text(at: OffsetDateTime) -> String {
    let d = crate::web::local_date(at);
    format!("{:02}-{:02}-{}", d.day(), u8::from(d.month()), d.year())
}

/// The chart to show: the patient's current chart (finalized visits other than this one),
/// overlaid with the teeth this revision charted.
pub async fn chart(
    conn: &mut PgConnection,
    patient_id: i64,
    visit: Option<&VisitHead>,
) -> anyhow::Result<Vec<ChartTooth>> {
    let latest = sqlx::query!(
        r#"SELECT DISTINCT ON (t.tooth_fdi) t.revision_id, t.tooth_fdi AS "tooth_fdi!: i16",
                  v.visit_no, v.visit_at
           FROM odontogram_tooth t
           JOIN visit_revision r ON r.id = t.revision_id AND r.status = 'finalized'
           JOIN visit v ON v.current_revision_id = r.id
           WHERE v.patient_id = $1 AND v.id <> $2
           ORDER BY t.tooth_fdi, v.visit_at DESC, v.id DESC"#,
        patient_id,
        visit.map_or(0, |v| v.id)
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut revisions: Vec<i64> = latest.iter().map(|r| r.revision_id).collect();
    if let Some(v) = visit {
        revisions.push(v.revision_id);
    }
    let all = states(conn, &revisions).await?;
    let mut out: BTreeMap<i16, ChartTooth> = BTreeMap::new();
    for r in latest {
        if let Some(state) = all.get(&(r.revision_id, r.tooth_fdi)) {
            out.insert(
                r.tooth_fdi,
                ChartTooth {
                    tooth: r.tooth_fdi,
                    source: Source::Earlier,
                    visit_no: Some(r.visit_no),
                    visit_at: Some(r.visit_at),
                    date: Some(date_text(r.visit_at)),
                    notation: notation(&state.entries),
                    state: state.clone(),
                },
            );
        }
    }
    if let Some(v) = visit {
        for ((rev, tooth), state) in &all {
            if *rev == v.revision_id {
                out.insert(
                    *tooth,
                    ChartTooth {
                        tooth: *tooth,
                        source: Source::Visit,
                        visit_no: Some(v.visit_no),
                        visit_at: Some(v.visit_at),
                        date: Some(date_text(v.visit_at)),
                        notation: notation(&state.entries),
                        state: state.clone(),
                    },
                );
            }
        }
    }
    Ok(out.into_values().collect())
}

/// Every finalized visit that charted the tooth, newest first (ODO-04).
pub async fn history(
    conn: &mut PgConnection,
    patient_id: i64,
    tooth: i16,
) -> anyhow::Result<Vec<ChartTooth>> {
    let rows = sqlx::query!(
        r#"SELECT t.revision_id, v.visit_no, v.visit_at
           FROM odontogram_tooth t
           JOIN visit_revision r ON r.id = t.revision_id AND r.status = 'finalized'
           JOIN visit v ON v.current_revision_id = r.id
           WHERE v.patient_id = $1 AND t.tooth_fdi = $2
           ORDER BY v.visit_at DESC, v.id DESC"#,
        patient_id,
        tooth
    )
    .fetch_all(&mut *conn)
    .await?;
    let revisions: Vec<i64> = rows.iter().map(|r| r.revision_id).collect();
    let all = states(conn, &revisions).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let state = all.get(&(r.revision_id, tooth))?.clone();
            Some(ChartTooth {
                tooth,
                source: Source::Earlier,
                visit_no: Some(r.visit_no),
                visit_at: Some(r.visit_at),
                date: Some(date_text(r.visit_at)),
                notation: notation(&state.entries),
                state,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(c: &str, surf: bool) -> Code {
        Code {
            code: c.to_owned(),
            group: "condition".to_owned(),
            label_id: c.to_owned(),
            label_en: c.to_owned(),
            takes_surfaces: surf,
            symbol: String::new(),
            colour: None,
        }
    }

    fn e(s: Option<&str>, c: &str) -> Entry {
        Entry {
            surfaces: s.map(str::to_owned),
            code: c.to_owned(),
            note: None,
        }
    }

    #[test]
    fn book_notation() {
        assert_eq!(
            notation(&[e(Some("O"), "cof"), e(None, "rct")]),
            "O cof-rct"
        );
        assert_eq!(
            notation(&[e(None, "mis"), e(None, "pon"), e(None, "pob")]),
            "mis-pon-pob"
        );
        let mut cfr = e(None, "cfr");
        cfr.note = Some("½ insisal".to_owned());
        assert_eq!(notation(&[cfr]), "cfr \"½ insisal\"");
    }

    #[test]
    fn surfaces_rules() {
        let codes = [code("cof", true), code("rct", false), code("car", true)];
        let ok = ToothState {
            entries: vec![e(Some("om"), "cof"), e(None, "rct")],
            ..Default::default()
        };
        let v = validate(16, &ok, &codes).unwrap_or_default();
        assert_eq!(v.entries[0].surfaces.as_deref(), Some("MO"));
        let need = ToothState {
            entries: vec![e(None, "car")],
            ..Default::default()
        };
        assert_eq!(validate(16, &need, &codes), Err(ToothError::NeedsSurfaces));
        let none = ToothState {
            entries: vec![e(Some("O"), "rct")],
            ..Default::default()
        };
        assert_eq!(validate(16, &none, &codes), Err(ToothError::NoSurfaces));
        assert_eq!(validate(19, &ok, &codes), Err(ToothError::NotFdi));
        assert_eq!(validate(55, &ok, &codes).map(|_| ()), Ok(()));
        let unknown = ToothState {
            entries: vec![e(None, "xyz")],
            ..Default::default()
        };
        assert_eq!(validate(16, &unknown, &codes), Err(ToothError::UnknownCode));
    }
}
