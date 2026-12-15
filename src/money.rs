//! Rupiah amounts: whole rupiah in `i64`, no decimals (G-04). Parsing, display and the
//! invoice arithmetic of SR-10 and D-082.

use crate::i18n::Locale;

/// Largest amount accepted anywhere (one billion rupiah).
pub const MAX_AMOUNT: i64 = 1_000_000_000;

/// Reads a typed amount: digits with optional `.`/`,`/space thousands separators and an
/// optional `Rp` prefix, e.g. `300.000`, `Rp 300,000`, `300000`. No decimals.
pub fn parse(s: &str) -> Option<i64> {
    let s = s.trim();
    let s = s
        .strip_prefix("Rp")
        .or_else(|| s.strip_prefix("rp"))
        .or_else(|| s.strip_prefix("RP"))
        .unwrap_or(s)
        .trim();
    if s.is_empty() {
        return None;
    }
    let mut digits = String::new();
    for c in s.chars() {
        match c {
            '0'..='9' => digits.push(c),
            '.' | ',' | ' ' | '\u{a0}' => {}
            _ => return None,
        }
    }
    if digits.is_empty() || digits.len() > 12 {
        return None;
    }
    digits.parse().ok().filter(|v| *v <= MAX_AMOUNT)
}

/// `450000` → `450.000` (Indonesian) or `450,000` (English).
pub fn group(amount: i64, locale: Locale) -> String {
    let sep = match locale {
        Locale::Id => '.',
        Locale::En => ',',
    };
    let digits = amount.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    if amount < 0 { format!("-{out}") } else { out }
}

/// `Rp 450.000`.
pub fn format(amount: i64, locale: Locale) -> String {
    format!("Rp {}", group(amount, locale))
}

/// A percentage with at most two decimals, 0–100, in hundredths of a percent
/// (`12,5` or `12.5` → 1250).
pub fn parse_percent(s: &str) -> Option<i64> {
    let s = s.trim().trim_end_matches('%').trim().replace(',', ".");
    if s.is_empty() {
        return None;
    }
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s.as_str(), ""),
    };
    if whole.is_empty()
        || whole.len() > 3
        || frac.len() > 2
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let w: i64 = whole.parse().ok()?;
    let f: i64 = if frac.is_empty() {
        0
    } else {
        format!("{frac:0<2}").parse().ok()?
    };
    let v = w * 100 + f;
    (v <= 10_000).then_some(v)
}

/// Hundredths of a percent as text: 1250 → `12.5`, 1000 → `10`.
pub fn percent_text(hundredths: i64) -> String {
    let w = hundredths / 100;
    let f = hundredths % 100;
    if f == 0 {
        w.to_string()
    } else if f % 10 == 0 {
        format!("{w}.{}", f / 10)
    } else {
        format!("{w}.{f:02}")
    }
}

/// The discount of `hundredths` percent on `subtotal`, rounded half up to the rupiah
/// (D-082): 10% of 333,333 = 33,333.
pub fn percent_of(subtotal: i64, hundredths: i64) -> i64 {
    // subtotal ≤ 99 × 10⁹ per line × lines; i128 keeps the product exact.
    let num = i128::from(subtotal) * i128::from(hundredths);
    let v = (num + 5_000) / 10_000;
    i64::try_from(v).unwrap_or(i64::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discount {
    None,
    /// Hundredths of a percent, 0–10,000.
    Percent(i64),
    Amount(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub subtotal: i64,
    pub discount: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotalsError {
    /// A fixed discount larger than the subtotal (SR-10: never a negative total).
    DiscountTooLarge,
}

/// Invoice total = Σ lines − discount; a percentage applies to the subtotal (SR-10).
pub fn totals(line_totals: &[i64], discount: Discount) -> Result<Totals, TotalsError> {
    let subtotal: i64 = line_totals.iter().sum();
    let discount = match discount {
        Discount::None => 0,
        Discount::Percent(h) => percent_of(subtotal, h),
        Discount::Amount(a) => {
            if a > subtotal {
                return Err(TotalsError::DiscountTooLarge);
            }
            a
        }
    };
    Ok(Totals {
        subtotal,
        discount,
        total: subtotal - discount,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_typed_amounts() {
        assert_eq!(parse("300.000"), Some(300_000));
        assert_eq!(parse("Rp 300,000"), Some(300_000));
        assert_eq!(parse(" 450000 "), Some(450_000));
        assert_eq!(parse("0"), Some(0));
        assert_eq!(parse(""), None);
        assert_eq!(parse("12.5k"), None);
        assert_eq!(parse("-5"), None);
        assert_eq!(parse("1000000001"), None);
    }

    #[test]
    fn groups_by_locale() {
        assert_eq!(format(450_000, Locale::Id), "Rp 450.000");
        assert_eq!(format(450_000, Locale::En), "Rp 450,000");
        assert_eq!(group(999, Locale::Id), "999");
        assert_eq!(group(1_000, Locale::Id), "1.000");
        assert_eq!(group(0, Locale::En), "0");
    }

    #[test]
    fn percent_parsing_and_rounding() {
        assert_eq!(parse_percent("10"), Some(1000));
        assert_eq!(parse_percent("12,5"), Some(1250));
        assert_eq!(parse_percent("12.55%"), Some(1255));
        assert_eq!(parse_percent("100"), Some(10_000));
        assert_eq!(parse_percent("100.01"), None);
        assert_eq!(parse_percent("1.234"), None);
        assert_eq!(percent_text(1250), "12.5");
        assert_eq!(percent_text(1000), "10");
        assert_eq!(percent_text(1255), "12.55");
        // D-082: half up to the rupiah.
        assert_eq!(percent_of(333_333, 1000), 33_333);
        assert_eq!(percent_of(333_335, 1000), 33_334);
        assert_eq!(percent_of(5, 1000), 1);
    }

    #[test]
    fn criterion_m4_6_totals() {
        let lines = [300_000, 200_000];
        let pct = totals(&lines, Discount::Percent(1000)).unwrap();
        assert_eq!(pct.total, 450_000);
        let amt = totals(&lines, Discount::Amount(50_000)).unwrap();
        assert_eq!(amt.total, 450_000);
        assert_eq!(
            totals(&lines, Discount::Amount(500_001)),
            Err(TotalsError::DiscountTooLarge)
        );
        assert_eq!(totals(&lines, Discount::Amount(500_000)).unwrap().total, 0);
    }
}
