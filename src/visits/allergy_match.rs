//! Drug-allergy matching for the prescription warning (SR-16, D-084, D-091).
//!
//! A drug name and an allergen match when, after a spelling normalisation that makes
//! Indonesian and English spellings equal ("Amoxicillin" = "Amoksisilin"), one contains
//! the other, or when both name a member of the same drug group (a brand and its generic,
//! or drugs of one class). A match is only a warning; it never blocks saving.

/// Drug groups, in natural spelling; normalised before comparing. Reviewed by the dentist
/// (D-091). A word in two groups (diclofenac) links to both.
const GROUPS: &[&[&str]] = &[
    // Penicillins.
    &[
        "penicillin",
        "amoxicillin",
        "ampicillin",
        "amoxan",
        "amoxsan",
        "amoxiclav",
        "augmentin",
    ],
    // Clindamycin and its brands.
    &["clindamycin", "albiotin", "cindala", "dalacin"],
    // Metamizole and its brands.
    &[
        "metamizole",
        "metampiron",
        "antalgin",
        "danalgin",
        "analsik",
        "novalgin",
    ],
    // Diclofenac and its brands.
    &["diclofenac", "caflam", "cataflam", "voltaren"],
    // NSAIDs, including the class words an allergen may be written as.
    &[
        "nsaid",
        "oains",
        "anti inflamasi non steroid",
        "mefenamic",
        "asam mefenamat",
        "ponstan",
        "diclofenac",
        "caflam",
        "cataflam",
        "voltaren",
        "ibuprofen",
        "proris",
        "aspirin",
        "asetosal",
        "acetylsalicylic",
        "piroxicam",
        "meloxicam",
        "ketorolac",
        "naproxen",
    ],
    // Povidone-iodine.
    &["iodine", "iodium", "yodium", "povidone", "betadine"],
];

/// Lower case, letters and digits only, words separated by one space, and the spelling
/// rules that turn English drug spellings into Indonesian ones: ph→f, th→t, x→ks, qu→kw,
/// q→k, c→s before e/i/y, ch→k, other c→k, y→i, double letters single, a final "e" of a
/// word longer than four letters dropped.
pub fn normalize(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut words = Vec::new();
    for raw in lower.split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let chars: Vec<char> = raw.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            match (c, next) {
                ('p', Some('h')) => {
                    out.push('f');
                    i += 1;
                }
                ('t', Some('h')) => {
                    out.push('t');
                    i += 1;
                }
                ('c', Some('h')) => {
                    out.push('k');
                    i += 1;
                }
                ('q', Some('u')) => {
                    out.push_str("kw");
                    i += 1;
                }
                ('q', _) => out.push('k'),
                ('x', _) => out.push_str("ks"),
                ('c', Some('e' | 'i' | 'y')) => out.push('s'),
                ('c', _) => out.push('k'),
                ('y', _) => out.push('i'),
                _ => out.push(c),
            }
            i += 1;
        }
        let mut word = String::new();
        for ch in out.chars() {
            if !word.ends_with(ch) {
                word.push(ch);
            }
        }
        if word.chars().count() > 4 && word.ends_with('e') {
            word.pop();
        }
        words.push(word);
    }
    words.join(" ")
}

/// True when `member` (normalised) appears in `text` (normalised) starting at a word.
fn has_word(text: &str, member: &str) -> bool {
    format!(" {text}").contains(&format!(" {member}"))
}

/// True when the drug name and the allergen match (see the module comment).
pub fn matches(drug_name: &str, allergen: &str) -> bool {
    let d = normalize(drug_name);
    let a = normalize(allergen);
    if d.is_empty() || a.is_empty() {
        return false;
    }
    if d.contains(&a) || a.contains(&d) {
        return true;
    }
    GROUPS.iter().any(|group| {
        let members: Vec<String> = group.iter().map(|m| normalize(m)).collect();
        members.iter().any(|m| has_word(&d, m)) && members.iter().any(|m| has_word(&a, m))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_and_indonesian_spellings_are_equal() {
        for (en, id) in [
            ("Amoxicillin", "amoksisilin"),
            ("Clindamycin", "klindamisin"),
            ("Penicillin", "penisilin"),
            ("Cephalexin", "sefaleksin"),
            ("Metronidazole", "metronidazol"),
            ("Paracetamol", "parasetamol"),
            ("Piroxicam", "piroksikam"),
        ] {
            assert_eq!(normalize(en), normalize(id), "{en} / {id}");
        }
    }

    #[test]
    fn the_flow_check_case_now_warns() {
        assert!(matches("Amoxicillin 500 mg", "Amoksisilin"));
        assert!(matches("Amoksisilin", "amoxicillin"));
    }

    #[test]
    fn plain_containment_still_matches() {
        assert!(matches("amoksisilin 500 mg", "Amoksisilin"));
        assert!(matches("Asam mefenamat", "asam mefenamat tablet"));
    }

    #[test]
    fn brands_and_classes_match() {
        assert!(matches("Amoxan Sirup", "penisilin"));
        assert!(matches("Albiotin 300 mg", "klindamisin"));
        assert!(matches("Antalgin 500 mg", "metamizol"));
        assert!(matches("Caflam 50 mg", "Cataflam"));
        assert!(matches("Asam mefenamat 500 mg", "OAINS"));
        assert!(matches("Cataflam 50 mg", "ibuprofen"));
        assert!(matches("Betadine obat kumur", "iodin"));
    }

    #[test]
    fn unrelated_drugs_do_not_match() {
        assert!(!matches("Asam mefenamat 500 mg", "Amoksisilin"));
        assert!(!matches("Clindamycin 300 mg", "penisilin"));
        assert!(!matches("Amoxicillin 500 mg", "lateks"));
        assert!(!matches("Antalgin 500 mg", "aspirin"));
        assert!(!matches("", "x"));
        assert!(!matches("x", " - "));
    }
}
