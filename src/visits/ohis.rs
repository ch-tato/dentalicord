//! OHI-S (SR-09, D-014, D-077): debris and calculus scores 0–3 on six index surfaces.
//!
//! DI = Σ debris / n, CI = Σ calculus / n, OHI-S = DI + CI, where n is the number of index
//! teeth scored; a tooth is scored for both or neither. Category on the 2-decimal value:
//! good ≤ 1.20, fair ≤ 3.00, poor above.

use sqlx::PgConnection;

use crate::i18n::Locale;

/// The index surfaces in their usual order, with the field-name stem.
pub const INDEX: [(&str, &str); 6] = [
    ("16b", "16 B"),
    ("11la", "11 La"),
    ("26b", "26 B"),
    ("36l", "36 L"),
    ("31la", "31 La"),
    ("46l", "46 L"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "ohis_category", rename_all = "snake_case")]
pub enum Category {
    Good,
    Fair,
    Poor,
}

impl Category {
    pub fn message_id(self) -> &'static str {
        match self {
            Category::Good => "ohis-good",
            Category::Fair => "ohis-fair",
            Category::Poor => "ohis-poor",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scores {
    /// In [`INDEX`] order; `None` = not scored.
    pub debris: [Option<i16>; 6],
    pub calculus: [Option<i16>; 6],
}

/// The computed index; values are hundredths (100 = 1.00).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Result {
    pub n: usize,
    pub di: i64,
    pub ci: i64,
    pub ohis: i64,
    pub category: Category,
}

/// Rounds `num / den` to hundredths, halves away from zero (as PostgreSQL `round`).
fn hundredths(num: i64, den: i64) -> i64 {
    (num * 200 + den) / (2 * den)
}

/// Two decimals with the language's decimal separator ("1,20" in Indonesian).
pub fn hundredths_text(v: i64, locale: Locale) -> String {
    let sep = match locale {
        Locale::Id => ',',
        Locale::En => '.',
    };
    format!("{}{sep}{:02}", v / 100, v % 100)
}

impl Scores {
    /// Field errors: out-of-range scores, or a tooth with only one of the two scores.
    pub fn validate(&self) -> Vec<(&'static str, &'static str)> {
        let mut errors = vec![];
        for i in 0..6 {
            let (d, c) = (self.debris[i], self.calculus[i]);
            if d.is_some_and(|v| !(0..=3).contains(&v)) || c.is_some_and(|v| !(0..=3).contains(&v))
            {
                errors.push(("ohis", "ohis-error-range"));
                break;
            }
            if d.is_some() != c.is_some() {
                errors.push(("ohis", "ohis-error-pair"));
                break;
            }
        }
        errors
    }

    pub fn is_empty(&self) -> bool {
        self.debris
            .iter()
            .chain(&self.calculus)
            .all(Option::is_none)
    }

    /// `None` when no tooth is scored or the scores are invalid.
    pub fn compute(&self) -> Option<Result> {
        if !self.validate().is_empty() {
            return None;
        }
        let scored: Vec<usize> = (0..6).filter(|i| self.debris[*i].is_some()).collect();
        let n = scored.len();
        if n == 0 {
            return None;
        }
        let sum = |a: &[Option<i16>; 6]| -> i64 {
            scored.iter().map(|i| i64::from(a[*i].unwrap_or(0))).sum()
        };
        let (sd, sc) = (sum(&self.debris), sum(&self.calculus));
        let den = i64::try_from(n).ok()?;
        let ohis = hundredths(sd + sc, den);
        let category = if ohis <= 120 {
            Category::Good
        } else if ohis <= 300 {
            Category::Fair
        } else {
            Category::Poor
        };
        Some(Result {
            n,
            di: hundredths(sd, den),
            ci: hundredths(sc, den),
            ohis,
            category,
        })
    }
}

pub async fn load(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Scores> {
    let r = sqlx::query!(
        r#"SELECT debris_16b, debris_11la, debris_26b, debris_36l, debris_31la, debris_46l,
                  calculus_16b, calculus_11la, calculus_26b, calculus_36l, calculus_31la,
                  calculus_46l
           FROM ohis_score WHERE revision_id = $1"#,
        revision_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(match r {
        Some(r) => Scores {
            debris: [
                r.debris_16b,
                r.debris_11la,
                r.debris_26b,
                r.debris_36l,
                r.debris_31la,
                r.debris_46l,
            ],
            calculus: [
                r.calculus_16b,
                r.calculus_11la,
                r.calculus_26b,
                r.calculus_36l,
                r.calculus_31la,
                r.calculus_46l,
            ],
        },
        None => Scores::default(),
    })
}

/// Stores the scores with the computed values (an empty set removes the block).
pub async fn save(conn: &mut PgConnection, revision_id: i64, s: &Scores) -> anyhow::Result<()> {
    if s.is_empty() {
        sqlx::query!("DELETE FROM ohis_score WHERE revision_id = $1", revision_id)
            .execute(conn)
            .await?;
        return Ok(());
    }
    let r = s.compute();
    let h = |v: i64| i32::try_from(v).ok();
    sqlx::query!(
        r#"INSERT INTO ohis_score (revision_id, debris_16b, debris_11la, debris_26b, debris_36l,
               debris_31la, debris_46l, calculus_16b, calculus_11la, calculus_26b, calculus_36l,
               calculus_31la, calculus_46l, di, ci, ohis, category)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                   $14::int / 100.0, $15::int / 100.0, $16::int / 100.0, $17)
           ON CONFLICT (revision_id) DO UPDATE SET
               debris_16b = EXCLUDED.debris_16b, debris_11la = EXCLUDED.debris_11la,
               debris_26b = EXCLUDED.debris_26b, debris_36l = EXCLUDED.debris_36l,
               debris_31la = EXCLUDED.debris_31la, debris_46l = EXCLUDED.debris_46l,
               calculus_16b = EXCLUDED.calculus_16b, calculus_11la = EXCLUDED.calculus_11la,
               calculus_26b = EXCLUDED.calculus_26b, calculus_36l = EXCLUDED.calculus_36l,
               calculus_31la = EXCLUDED.calculus_31la, calculus_46l = EXCLUDED.calculus_46l,
               di = EXCLUDED.di, ci = EXCLUDED.ci, ohis = EXCLUDED.ohis,
               category = EXCLUDED.category"#,
        revision_id,
        s.debris[0],
        s.debris[1],
        s.debris[2],
        s.debris[3],
        s.debris[4],
        s.debris[5],
        s.calculus[0],
        s.calculus[1],
        s.calculus[2],
        s.calculus[3],
        s.calculus[4],
        s.calculus[5],
        r.and_then(|r| h(r.di)),
        r.and_then(|r| h(r.ci)),
        r.and_then(|r| h(r.ohis)),
        r.map(|r| r.category) as Option<Category>
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scores(d: [Option<i16>; 6], c: [Option<i16>; 6]) -> Scores {
        Scores {
            debris: d,
            calculus: c,
        }
    }

    #[test]
    fn criterion_six() {
        let s = scores([Some(1); 6], [Some(0); 6]);
        let r = s.compute().unwrap_or_else(|| panic!("no result"));
        assert_eq!(
            (r.n, r.di, r.ci, r.ohis, r.category),
            (6, 100, 0, 100, Category::Good)
        );
        assert_eq!(hundredths_text(r.di, Locale::En), "1.00");
        assert_eq!(hundredths_text(320, Locale::Id), "3,20");
        // One tooth unscored: divide by 5.
        let s = scores(
            [Some(1), Some(1), Some(1), Some(1), Some(1), None],
            [Some(1), Some(0), Some(0), Some(0), Some(0), None],
        );
        let r = s.compute().unwrap_or_else(|| panic!("no result"));
        assert_eq!((r.n, r.di, r.ci, r.ohis), (5, 100, 20, 120));
    }

    #[test]
    fn categories_and_rounding() {
        // 8 / 6 = 1.333… → 1.33 fair.
        let s = scores(
            [Some(1), Some(1), Some(1), Some(1), Some(2), Some(2)],
            [Some(0); 6],
        );
        let r = s.compute().unwrap_or_else(|| panic!("no result"));
        assert_eq!((r.ohis, r.category), (133, Category::Fair));
        // 19 / 6 = 3.166… → 3.17 poor.
        let s = scores(
            [Some(3); 6],
            [Some(0), Some(0), Some(0), Some(0), Some(0), Some(1)],
        );
        let r = s.compute().unwrap_or_else(|| panic!("no result"));
        assert_eq!((r.ohis, r.category), (317, Category::Poor));
        // 2 / 3 = 0.666… → 0.67 (half away from zero).
        assert_eq!(hundredths(2, 3), 67);
        assert_eq!(hundredths(1, 8), 13);
    }

    #[test]
    fn pairs_and_ranges() {
        let s = scores([Some(1), None, None, None, None, None], [None; 6]);
        assert_eq!(s.validate(), vec![("ohis", "ohis-error-pair")]);
        assert!(s.compute().is_none());
        let s = scores(
            [Some(4), None, None, None, None, None],
            [Some(0), None, None, None, None, None],
        );
        assert_eq!(s.validate(), vec![("ohis", "ohis-error-range")]);
        assert!(Scores::default().compute().is_none());
    }
}
