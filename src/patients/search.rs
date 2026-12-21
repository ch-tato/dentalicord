//! One search box (PAT-06): patient number, name fragment (typo-tolerant, `pg_trgm`) and
//! DOB match partially; phone, NIK and BPJS number match exactly on the full value
//! through their blind indexes (D-050), so no identifier is compared in plaintext.

use sqlx::PgConnection;
use time::{Date, Month};

use super::identity::{self, BPJS_DOMAIN, Insurance, NIK_DOMAIN, PHONE_DOMAIN, Pronoun, Sex};
use crate::crypto::Keyring;

/// Name matches below this word similarity are dropped.
pub const NAME_SIMILARITY: f32 = 0.5;
pub const LIMIT: i64 = 50;

pub struct Hit {
    pub id: i64,
    pub patient_no: String,
    pub full_name: String,
    pub pronoun: Option<Pronoun>,
    pub sex: Option<Sex>,
    pub insurance: Option<Insurance>,
    pub dob: Option<Date>,
    pub dob_is_estimated: bool,
    pub needs_completion: bool,
    pub archived: bool,
}

/// What a query string is searched as.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub patient_no_exact: Option<String>,
    /// `LIKE` pattern on the upper-case number.
    pub patient_no_prefix: Option<String>,
    pub nik: bool,
    pub bpjs: bool,
    pub phone: Option<String>,
    pub dob_from: Option<Date>,
    /// Exclusive.
    pub dob_to: Option<Date>,
    pub name: Option<String>,
    pub digits: String,
}

fn parse_date_query(q: &str) -> Option<(Date, Date)> {
    let parts: Vec<&str> = q.split(['/', '-', '.']).collect();
    let num = |s: &str| s.parse::<i32>().ok();
    let day = |y: i32, m: i32, d: i32| {
        let m = Month::try_from(u8::try_from(m).ok()?).ok()?;
        Date::from_calendar_date(y, m, u8::try_from(d).ok()?).ok()
    };
    match parts.as_slice() {
        // yyyy-mm-dd
        [y, m, d] if y.len() == 4 => {
            let d = day(num(y)?, num(m)?, num(d)?)?;
            Some((d, d.next_day()?))
        }
        // dd/mm/yyyy
        [d, m, y] if y.len() == 4 => {
            let d = day(num(y)?, num(m)?, num(d)?)?;
            Some((d, d.next_day()?))
        }
        // mm/yyyy
        [m, y] if y.len() == 4 && m.len() <= 2 => {
            let (y, m) = (num(y)?, num(m)?);
            let from = day(y, m, 1)?;
            let to = if m == 12 {
                day(y + 1, 1, 1)?
            } else {
                day(y, m + 1, 1)?
            };
            Some((from, to))
        }
        // yyyy
        [y] if y.len() == 4 => {
            let y = num(y)?;
            (1890..=2200)
                .contains(&y)
                .then(|| Some((day(y, 1, 1)?, day(y + 1, 1, 1)?)))?
        }
        _ => None,
    }
}

pub fn plan(q: &str) -> Plan {
    let q = q.trim();
    let mut p = Plan::default();
    if q.is_empty() {
        return p;
    }
    let compact: String = q.chars().filter(|c| !c.is_whitespace()).collect();
    let upper = compact.to_uppercase();
    if let Some(n) = upper.strip_prefix("P_").or_else(|| upper.strip_prefix('P'))
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
    {
        p.patient_no_exact = Some(format!("P_{}", n.trim_start_matches('0')));
        p.patient_no_prefix = Some(format!("P\\_{n}%"));
        return p;
    }
    let only_number_chars = compact
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '(' | ')' | '.' | '/'));
    if only_number_chars {
        let digits = identity::digits(&compact);
        if let Some((from, to)) = parse_date_query(&compact) {
            p.dob_from = Some(from);
            p.dob_to = Some(to);
        }
        if !compact.contains('/') {
            if digits.len() <= 7
                && !digits.is_empty()
                && compact.bytes().all(|b| b.is_ascii_digit())
            {
                p.patient_no_exact = Some(format!("P_{}", digits.trim_start_matches('0')));
                p.patient_no_prefix = Some(format!("P\\_{digits}%"));
            }
            p.nik = digits.len() == 16;
            p.bpjs = digits.len() == 13;
            p.phone = identity::normalize_phone(&compact);
        }
        p.digits = digits;
        return p;
    }
    let name: String = q
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    // `levenshtein` takes at most 255 characters; names are at most 200.
    p.name = Some(name.chars().take(200).collect());
    p
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Runs a search. Archived and merged patients are left out unless `include_archived`.
/// An empty query lists the most recently registered patients.
pub async fn search(
    conn: &mut PgConnection,
    keys: &Keyring,
    q: &str,
    include_archived: bool,
) -> anyhow::Result<Vec<Hit>> {
    let limit = if q.trim().is_empty() { 20 } else { LIMIT };
    search_page(conn, keys, q, include_archived, limit, 0).await
}

/// One page of [`search`]'s results, in the same order: `limit` rows after skipping
/// `offset` (global search pages through them, D-099).
pub async fn search_page(
    conn: &mut PgConnection,
    keys: &Keyring,
    q: &str,
    include_archived: bool,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Hit>> {
    let p = plan(q);
    let empty = q.trim().is_empty();
    let nik = p.nik.then(|| keys.blind_index(NIK_DOMAIN, &p.digits));
    let bpjs = p.bpjs.then(|| keys.blind_index(BPJS_DOMAIN, &p.digits));
    let phone = p
        .phone
        .as_deref()
        .map(|ph| keys.blind_index(PHONE_DOMAIN, ph));
    let name_like = p.name.as_deref().map(|n| format!("%{}%", like_escape(n)));
    // `<%` uses the trigram index with this threshold; custom plans let the unused
    // branches (NULL parameters) drop out, so the name branches can use the index. The
    // planner underrates trigram matching: for a common name it would rather compare
    // every row (about 4x slower at 10,000 patients), so sequential scans are off here.
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    sqlx::query!(
        "SELECT set_config('pg_trgm.word_similarity_threshold', $1, true) AS a,
                set_config('plan_cache_mode', 'force_custom_plan', true) AS b,
                set_config('enable_seqscan', 'off', true) AS c",
        NAME_SIMILARITY.to_string()
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        r#"SELECT p.id, p.patient_no, v.full_name, v.pronoun AS "pronoun: Pronoun",
                  v.sex AS "sex: Sex", v.insurance_status AS "insurance: Insurance",
                  v.dob, v.dob_is_estimated, p.needs_completion,
                  p.archived_at IS NOT NULL AS "archived!"
           FROM patient p JOIN patient_version v ON v.id = p.current_version_id
           WHERE ($1 OR p.archived_at IS NULL)
             AND ($2
                  OR p.patient_no = $3
                  OR p.patient_no LIKE $4
                  OR v.nik_bidx = $5 OR v.parent_nik_bidx = $5
                  OR v.bpjs_no_bidx = $6
                  OR v.phone_bidx = $7
                  OR (v.dob >= $8 AND v.dob < $9)
                  OR lower(v.full_name) LIKE $10
                  OR $11 <% lower(v.full_name))
           ORDER BY (p.patient_no = $3) DESC NULLS LAST,
                    -- Names: the fragment as typed first, then the closest spelling of the
                    -- name's start, then trigram similarity.
                    CASE WHEN $11::text IS NULL OR lower(v.full_name) LIKE $10 THEN 0
                         ELSE levenshtein($11, lower(left(v.full_name, length($11)))) END,
                    CASE WHEN $11::text IS NULL THEN 0
                         ELSE word_similarity($11, lower(v.full_name)) END DESC,
                    p.id DESC
           LIMIT $12 OFFSET $13"#,
        include_archived,
        empty,
        p.patient_no_exact,
        p.patient_no_prefix,
        nik,
        bpjs,
        phone,
        p.dob_from,
        p.dob_to,
        name_like,
        p.name,
        limit,
        offset,
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| Hit {
            id: r.id,
            patient_no: r.patient_no,
            full_name: r.full_name,
            pronoun: r.pronoun,
            sex: r.sex,
            insurance: r.insurance,
            dob: r.dob,
            dob_is_estimated: r.dob_is_estimated,
            needs_completion: r.needs_completion,
            archived: r.archived,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn plans() {
        let p = plan("p_ 123");
        assert_eq!(p.patient_no_exact.as_deref(), Some("P_123"));
        assert_eq!(p.patient_no_prefix.as_deref(), Some("P\\_123%"));
        assert!(plan("9901010101010001").nik);
        assert!(plan("0001234567890").bpjs);
        assert_eq!(plan("0812-3456-789").phone.as_deref(), Some("08123456789"));
        let p = plan("17/05/1990");
        assert_eq!(p.dob_from, Some(date!(1990 - 05 - 17)));
        assert_eq!(p.patient_no_exact, None);
        // As dates are shown on screen and on paper.
        let p = plan("17-05-1990");
        assert_eq!(p.dob_from, Some(date!(1990 - 05 - 17)));
        assert_eq!(p.dob_to, Some(date!(1990 - 05 - 18)));
        assert_eq!(p.phone, None);
        let p = plan("1990");
        assert_eq!(p.dob_from, Some(date!(1990 - 01 - 01)));
        assert_eq!(p.patient_no_exact.as_deref(), Some("P_1990"));
        assert_eq!(plan("05/1990").dob_to, Some(date!(1990 - 06 - 01)));
        assert_eq!(plan("05-1990").dob_to, Some(date!(1990 - 06 - 01)));
        assert_eq!(
            plan("  Budi  Santoso ").name.as_deref(),
            Some("budi santoso")
        );
        assert_eq!(plan(""), Plan::default());
    }
}
