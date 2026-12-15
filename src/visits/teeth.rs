//! FDI tooth numbers, surfaces and tooth picks (D-017, D-018, D-076).

/// Every FDI tooth: permanent 11–18, 21–28, 31–38, 41–48; primary 51–55 … 81–85.
pub fn is_fdi(t: i16) -> bool {
    let (q, n) = (t / 10, t % 10);
    ((1..=4).contains(&q) && (1..=8).contains(&n)) || ((5..=8).contains(&q) && (1..=5).contains(&n))
}

pub fn all_teeth() -> impl Iterator<Item = i16> {
    (11..=85).filter(|t| is_fdi(*t))
}

/// A tooth number, surface letter or pick that is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadTeeth;

impl std::fmt::Display for BadTeeth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid tooth or surface")
    }
}

impl std::error::Error for BadTeeth {}

const SURFACE_ORDER: [char; 5] = ['M', 'O', 'D', 'V', 'L'];

/// Surfaces in the book's order (`M O D V L`), each once; `None` for empty input,
/// `Err` for anything else.
pub fn normalize_surfaces(s: &str) -> Result<Option<String>, BadTeeth> {
    let mut seen = [false; 5];
    for c in s.chars().filter(|c| !c.is_whitespace()) {
        let i = SURFACE_ORDER
            .iter()
            .position(|x| *x == c.to_ascii_uppercase())
            .ok_or(BadTeeth)?;
        if seen[i] {
            return Err(BadTeeth);
        }
        seen[i] = true;
    }
    let out: String = SURFACE_ORDER
        .iter()
        .zip(seen)
        .filter(|(_, s)| *s)
        .map(|(c, _)| *c)
        .collect();
    Ok(Some(out).filter(|o| !o.is_empty()))
}

/// A tooth chosen on the picker, with surfaces when the field takes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub tooth: i16,
    pub surfaces: Option<String>,
}

/// Parses the picker's value: `16:MO 26 36:O` (space- or comma-separated). Teeth are
/// sorted and unique.
pub fn parse_picks(value: &str, allow_surfaces: bool) -> Result<Vec<Pick>, BadTeeth> {
    let mut out: Vec<Pick> = vec![];
    for part in value.split([' ', ',']).filter(|p| !p.is_empty()) {
        let (t, s) = part.split_once(':').unwrap_or((part, ""));
        let tooth: i16 = t.parse().map_err(|_| BadTeeth)?;
        if !is_fdi(tooth) || out.iter().any(|p| p.tooth == tooth) {
            return Err(BadTeeth);
        }
        let surfaces = normalize_surfaces(s)?;
        if surfaces.is_some() && !allow_surfaces {
            return Err(BadTeeth);
        }
        out.push(Pick { tooth, surfaces });
    }
    out.sort_by_key(|p| p.tooth);
    Ok(out)
}

/// The picker's value for the given picks.
pub fn picks_value(picks: &[Pick]) -> String {
    picks
        .iter()
        .map(|p| match &p.surfaces {
            Some(s) => format!("{}:{s}", p.tooth),
            None => p.tooth.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Readable text: `16 MO, 26`.
pub fn picks_text(picks: &[Pick]) -> String {
    picks
        .iter()
        .map(|p| match &p.surfaces {
            Some(s) => format!("{} {s}", p.tooth),
            None => p.tooth.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fdi_set() {
        assert_eq!(all_teeth().count(), 32 + 20);
        for t in [11, 18, 48, 51, 55, 85] {
            assert!(is_fdi(t), "{t}");
        }
        for t in [0, 10, 19, 49, 56, 86, 90, 91, -11] {
            assert!(!is_fdi(t), "{t}");
        }
    }

    #[test]
    fn surfaces_are_ordered() {
        assert_eq!(normalize_surfaces("om"), Ok(Some("MO".to_owned())));
        assert_eq!(
            normalize_surfaces("L V D O M"),
            Ok(Some("MODVL".to_owned()))
        );
        assert_eq!(normalize_surfaces(""), Ok(None));
        assert_eq!(normalize_surfaces("MM"), Err(BadTeeth));
        assert_eq!(normalize_surfaces("X"), Err(BadTeeth));
    }

    #[test]
    fn picks_round_trip() {
        let p = parse_picks("26, 16:om 36:O", true).unwrap_or_default();
        assert_eq!(picks_value(&p), "16:MO 26 36:O");
        assert_eq!(picks_text(&p), "16 MO, 26, 36 O");
        assert!(parse_picks("16:MO", false).is_err());
        assert!(parse_picks("19", true).is_err());
        assert!(parse_picks("16 16", true).is_err());
        assert_eq!(parse_picks("", true), Ok(vec![]));
    }
}
