//! ICD-10 and ICD-9-CM lookup, and Admin's label and shortlist edits (D-016, D-076).

use sqlx::PgConnection;

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::i18n::Locale;
use crate::refdata::CodeSet;

pub const SEARCH_LIMIT: i64 = 80;
/// Upper bound for listing the whole dental shortlist.
pub const SHORTLIST_LIMIT: i64 = 400;
pub const MAX_LABEL: usize = 300;

#[derive(Debug, Clone)]
pub struct CodeRow {
    pub code: String,
    pub title_en: String,
    pub label_id: Option<String>,
    pub is_dental_shortlist: bool,
    /// ICD-10: has no sub-codes, so it may be chosen (D-076). ICD-9-CM: always true.
    pub is_billable: bool,
}

impl CodeRow {
    /// The Indonesian label in the Indonesian UI when set, otherwise the official title.
    pub fn label(&self, locale: Locale) -> &str {
        match (locale, &self.label_id) {
            (Locale::Id, Some(l)) => l,
            _ => &self.title_en,
        }
    }
}

/// How a query is read: a code prefix (`k021`, `K02.1`, `23.0`) or words of the title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Empty,
    CodePrefix(String),
    Words(Vec<String>),
}

pub fn parse_query(set: CodeSet, q: &str) -> Query {
    let q = q.trim();
    if q.is_empty() {
        return Query::Empty;
    }
    let compact: String = q
        .chars()
        .filter(|c| *c != '.')
        .collect::<String>()
        .to_uppercase();
    let bytes = compact.as_bytes();
    let code_like = match set {
        CodeSet::Icd10 => {
            bytes.len() >= 2
                && bytes.len() <= 5
                && bytes[0].is_ascii_alphabetic()
                && bytes[1..].iter().all(u8::is_ascii_digit)
        }
        CodeSet::Icd9cm => {
            !bytes.is_empty() && bytes.len() <= 4 && bytes.iter().all(u8::is_ascii_digit)
        }
    };
    if code_like {
        let split = match set {
            CodeSet::Icd10 => 3,
            CodeSet::Icd9cm => 2,
        };
        let prefix = if compact.len() > split {
            format!("{}.{}", &compact[..split], &compact[split..])
        } else {
            compact
        };
        return Query::CodePrefix(prefix);
    }
    Query::Words(
        q.split_whitespace()
            .map(|w| {
                w.to_lowercase()
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            })
            .take(6)
            .collect(),
    )
}

/// Search: shortlist first, then by code. An empty query lists the shortlist.
pub async fn search(
    conn: &mut PgConnection,
    set: CodeSet,
    q: &str,
    shortlist_only: bool,
) -> anyhow::Result<Vec<CodeRow>> {
    let (prefix, words): (Option<String>, Vec<String>) = match parse_query(set, q) {
        Query::Empty => (None, vec![]),
        Query::CodePrefix(p) => (Some(p.replace('.', "\\.") + "%"), vec![]),
        Query::Words(w) => (None, w),
    };
    let shortlist_only = shortlist_only || (prefix.is_none() && words.is_empty());
    // The whole shortlist fits (it is a curated list); a search stays capped.
    let limit = if shortlist_only {
        SHORTLIST_LIMIT
    } else {
        SEARCH_LIMIT
    };
    let rows = match set {
        CodeSet::Icd10 => {
            sqlx::query_as!(
                CodeRow,
                r#"SELECT code, title_en, label_id, is_dental_shortlist, is_billable
               FROM icd10_code
               WHERE (NOT $1 OR is_dental_shortlist)
                 AND ($2::text IS NULL OR code LIKE $2)
                 AND NOT EXISTS (SELECT FROM UNNEST($3::text[]) w
                                 WHERE NOT (lower(title_en) LIKE '%' || w || '%'
                                            OR lower(coalesce(label_id, '')) LIKE '%' || w || '%'))
               ORDER BY is_dental_shortlist DESC, code
               LIMIT $4"#,
                shortlist_only,
                prefix,
                &words,
                limit
            )
            .fetch_all(conn)
            .await?
        }
        CodeSet::Icd9cm => {
            sqlx::query_as!(
                CodeRow,
                r#"SELECT code, title_en, label_id, is_dental_shortlist, true AS "is_billable!"
               FROM icd9cm_code
               WHERE (NOT $1 OR is_dental_shortlist)
                 AND ($2::text IS NULL OR code LIKE $2)
                 AND NOT EXISTS (SELECT FROM UNNEST($3::text[]) w
                                 WHERE NOT (lower(title_en) LIKE '%' || w || '%'
                                            OR lower(coalesce(label_id, '')) LIKE '%' || w || '%'))
               ORDER BY is_dental_shortlist DESC, code
               LIMIT $4"#,
                shortlist_only,
                prefix,
                &words,
                limit
            )
            .fetch_all(conn)
            .await?
        }
    };
    Ok(rows)
}

pub async fn get(
    conn: &mut PgConnection,
    set: CodeSet,
    code: &str,
) -> anyhow::Result<Option<CodeRow>> {
    Ok(match set {
        CodeSet::Icd10 => {
            sqlx::query_as!(
                CodeRow,
                r#"SELECT code, title_en, label_id, is_dental_shortlist, is_billable
               FROM icd10_code WHERE code = $1"#,
                code
            )
            .fetch_optional(conn)
            .await?
        }
        CodeSet::Icd9cm => {
            sqlx::query_as!(
                CodeRow,
                r#"SELECT code, title_en, label_id, is_dental_shortlist, true AS "is_billable!"
               FROM icd9cm_code WHERE code = $1"#,
                code
            )
            .fetch_optional(conn)
            .await?
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOutcome {
    Saved,
    Unchanged,
    NotFound,
    TooLong,
}

/// Admin sets a code's Indonesian label (empty = none) and shortlist flag; audited.
pub async fn update(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    set: CodeSet,
    code: &str,
    label: &str,
    shortlist: bool,
) -> anyhow::Result<UpdateOutcome> {
    let label = Some(label.trim()).filter(|l| !l.is_empty());
    if label.is_some_and(|l| l.chars().count() > MAX_LABEL) {
        return Ok(UpdateOutcome::TooLong);
    }
    let Some(old) = get(conn, set, code).await? else {
        return Ok(UpdateOutcome::NotFound);
    };
    let mut changed = vec![];
    if old.label_id.as_deref() != label {
        changed.push("label_id".to_owned());
    }
    if old.is_dental_shortlist != shortlist {
        changed.push("is_dental_shortlist".to_owned());
    }
    if changed.is_empty() {
        return Ok(UpdateOutcome::Unchanged);
    }
    match set {
        CodeSet::Icd10 => {
            sqlx::query!(
                "UPDATE icd10_code SET label_id = $2, is_dental_shortlist = $3 WHERE code = $1",
                code,
                label,
                shortlist
            )
            .execute(&mut *conn)
            .await?
        }
        CodeSet::Icd9cm => {
            sqlx::query!(
                "UPDATE icd9cm_code SET label_id = $2, is_dental_shortlist = $3 WHERE code = $1",
                code,
                label,
                shortlist
            )
            .execute(&mut *conn)
            .await?
        }
    };
    let mut e = client
        .stamp(AuditEntry::new(AuditAction::Update))
        .entity(&format!("{}_code", set.name()), None)
        .reason(code);
    e.user_id = Some(actor.id);
    e.changed_fields = Some(changed);
    audit::record(conn, &e).await?;
    Ok(UpdateOutcome::Saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        assert_eq!(
            parse_query(CodeSet::Icd10, "k021"),
            Query::CodePrefix("K02.1".into())
        );
        assert_eq!(
            parse_query(CodeSet::Icd10, "K02.1"),
            Query::CodePrefix("K02.1".into())
        );
        assert_eq!(
            parse_query(CodeSet::Icd10, "k02"),
            Query::CodePrefix("K02".into())
        );
        assert_eq!(
            parse_query(CodeSet::Icd9cm, "2309"),
            Query::CodePrefix("23.09".into())
        );
        assert_eq!(
            parse_query(CodeSet::Icd9cm, "96.54"),
            Query::CodePrefix("96.54".into())
        );
        assert_eq!(
            parse_query(CodeSet::Icd10, "Karies 50%"),
            Query::Words(vec!["karies".into(), "50\\%".into()])
        );
        assert_eq!(parse_query(CodeSet::Icd10, "  "), Query::Empty);
    }
}
