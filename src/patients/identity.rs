//! Patient identity: the fields of one `patient_version`, their validation (SR-03, SR-04)
//! and the encryption of identifiers (D-050).

use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime};

use crate::crypto::Keyring;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "pronoun")]
pub enum Pronoun {
    #[sqlx(rename = "Tn.")]
    Tn,
    #[sqlx(rename = "Ny.")]
    Ny,
    #[sqlx(rename = "Sdr.")]
    Sdr,
    #[sqlx(rename = "Nn.")]
    Nn,
    #[sqlx(rename = "An.")]
    An,
    #[sqlx(rename = "By.")]
    By,
}

impl Pronoun {
    pub const ALL: [Pronoun; 6] = [
        Pronoun::Tn,
        Pronoun::Ny,
        Pronoun::Sdr,
        Pronoun::Nn,
        Pronoun::An,
        Pronoun::By,
    ];

    /// As written in documents (D-008).
    pub fn code(self) -> &'static str {
        match self {
            Pronoun::Tn => "Tn.",
            Pronoun::Ny => "Ny.",
            Pronoun::Sdr => "Sdr.",
            Pronoun::Nn => "Nn.",
            Pronoun::An => "An.",
            Pronoun::By => "By.",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.code() == s)
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Pronoun::Tn => "pronoun-tn",
            Pronoun::Ny => "pronoun-ny",
            Pronoun::Sdr => "pronoun-sdr",
            Pronoun::Nn => "pronoun-nn",
            Pronoun::An => "pronoun-an",
            Pronoun::By => "pronoun-by",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "sex")]
pub enum Sex {
    L,
    P,
}

impl Sex {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "L" => Some(Sex::L),
            "P" => Some(Sex::P),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Sex::L => "L",
            Sex::P => "P",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Sex::L => "sex-l",
            Sex::P => "sex-p",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "insurance_status")]
pub enum Insurance {
    #[sqlx(rename = "BPJS")]
    Bpjs,
    #[sqlx(rename = "UMUM")]
    Umum,
}

impl Insurance {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "BPJS" => Some(Insurance::Bpjs),
            "UMUM" => Some(Insurance::Umum),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Insurance::Bpjs => "BPJS",
            Insurance::Umum => "UMUM",
        }
    }

    /// Message id of the label shown on screen.
    pub fn message_id(self) -> &'static str {
        match self {
            Insurance::Bpjs => "insurance-bpjs",
            Insurance::Umum => "insurance-umum",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "parent_relationship", rename_all = "snake_case")]
pub enum ParentRel {
    Mother,
    Father,
}

impl ParentRel {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "mother" => Some(ParentRel::Mother),
            "father" => Some(ParentRel::Father),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            ParentRel::Mother => "mother",
            ParentRel::Father => "father",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            ParentRel::Mother => "parent-mother",
            ParentRel::Father => "parent-father",
        }
    }
}

/// A validated identity, in plaintext. Never logged: no `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub nik: Option<String>,
    pub parent_nik: Option<String>,
    pub parent_rel: Option<ParentRel>,
    pub bpjs_no: Option<String>,
    pub bpjs_faskes_name: Option<String>,
    pub pronoun: Pronoun,
    pub full_name: String,
    pub sex: Sex,
    pub insurance: Insurance,
    pub dob: Date,
    pub dob_is_estimated: bool,
    pub occupation: String,
    pub addr_street: String,
    pub addr_rt: Option<String>,
    pub addr_rw: Option<String>,
    pub addr_village_code: String,
    pub addr_postal_code: Option<String>,
    pub head_of_family_name: String,
    pub head_of_family_occupation: String,
    pub phone: String,
    pub emergency_name: String,
    pub emergency_relationship: String,
    pub emergency_phone: String,
}

/// Names of the identity fields, as in `patient_version`, that differ between two
/// forms. Only these names reach the audit log (D-047). Both forms should come from
/// stored or validated data (see [`IdentityForm::from_identity`]).
pub fn changed_fields(old: &IdentityForm, new: &IdentityForm) -> Vec<String> {
    let pairs: [(&str, &str, &str); 23] = [
        ("nik", &old.nik, &new.nik),
        ("parent_nik", &old.parent_nik, &new.parent_nik),
        ("parent_nik_relationship", &old.parent_rel, &new.parent_rel),
        ("bpjs_no", &old.bpjs_no, &new.bpjs_no),
        (
            "bpjs_faskes_name",
            &old.bpjs_faskes_name,
            &new.bpjs_faskes_name,
        ),
        ("pronoun", &old.pronoun, &new.pronoun),
        ("full_name", &old.full_name, &new.full_name),
        ("sex", &old.sex, &new.sex),
        ("insurance_status", &old.insurance, &new.insurance),
        ("dob", &old.dob, &new.dob),
        (
            "dob_is_estimated",
            if old.dob_is_estimated.is_some() {
                "1"
            } else {
                ""
            },
            if new.dob_is_estimated.is_some() {
                "1"
            } else {
                ""
            },
        ),
        ("occupation", &old.occupation, &new.occupation),
        ("addr_street", &old.addr_street, &new.addr_street),
        ("addr_rt", &old.addr_rt, &new.addr_rt),
        ("addr_rw", &old.addr_rw, &new.addr_rw),
        (
            "addr_village_code",
            &old.addr_village_code,
            &new.addr_village_code,
        ),
        (
            "addr_postal_code",
            &old.addr_postal_code,
            &new.addr_postal_code,
        ),
        (
            "head_of_family_name",
            &old.head_of_family_name,
            &new.head_of_family_name,
        ),
        (
            "head_of_family_occupation",
            &old.head_of_family_occupation,
            &new.head_of_family_occupation,
        ),
        ("phone", &old.phone, &new.phone),
        ("emergency_name", &old.emergency_name, &new.emergency_name),
        (
            "emergency_relationship",
            &old.emergency_relationship,
            &new.emergency_relationship,
        ),
        (
            "emergency_phone",
            &old.emergency_phone,
            &new.emergency_phone,
        ),
    ];
    pairs
        .into_iter()
        .filter(|(_, a, b)| a != b)
        .map(|(n, _, _)| n.to_owned())
        .collect()
}

/// Digits only.
pub fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// Normalizes an Indonesian mobile number to `08…` (D-050): spaces, dashes, dots and
/// brackets dropped, a `+62`/`62` prefix becomes `0`. Returns `None` unless the result
/// is `08` followed by 8–11 digits.
pub fn normalize_phone(s: &str) -> Option<String> {
    let t: String = s
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '.' | '(' | ')'))
        .collect();
    let t = t.strip_prefix('+').unwrap_or(&t);
    if !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = match t.strip_prefix("62") {
        Some(rest) => format!("0{rest}"),
        None => t.to_owned(),
    };
    (n.starts_with("08") && (10..=13).contains(&n.len())).then_some(n)
}

/// For blind indexes: identifiers are compared on their digits.
pub fn normalize_digits(s: &str) -> String {
    digits(s)
}

/// For the phone blind index: the normalized form, or the digits if not a valid number.
pub fn normalize_phone_index(s: &str) -> String {
    normalize_phone(s).unwrap_or_else(|| digits(s))
}

pub const NIK_DOMAIN: &str = "nik";
pub const BPJS_DOMAIN: &str = "bpjs";
pub const PHONE_DOMAIN: &str = "phone";

/// The raw form, as typed: every field a string. Shared by registration and edit.
// No `Debug`: holds identifiers in plaintext.
#[derive(Default, Clone, Deserialize)]
#[serde(default)]
pub struct IdentityForm {
    pub nik: String,
    pub parent_nik: String,
    pub parent_rel: String,
    pub bpjs_no: String,
    pub bpjs_faskes_name: String,
    pub pronoun: String,
    pub full_name: String,
    pub sex: String,
    pub insurance: String,
    pub dob: String,
    /// An age in years, used when the DOB is unknown (D-009).
    pub age_years: String,
    pub dob_is_estimated: Option<String>,
    pub occupation: String,
    pub addr_street: String,
    pub addr_rt: String,
    pub addr_rw: String,
    pub province: String,
    pub regency: String,
    pub district: String,
    pub addr_village_code: String,
    pub addr_postal_code: String,
    pub head_of_family_name: String,
    pub head_of_family_occupation: String,
    pub phone: String,
    pub emergency_name: String,
    pub emergency_relationship: String,
    pub emergency_phone: String,
}

impl IdentityForm {
    pub fn from_identity(i: &Identity) -> Self {
        let village = i.addr_village_code.clone();
        let mut parts = village.split('.');
        let p = parts.next().unwrap_or_default().to_owned();
        let r = parts.next().map(|x| format!("{p}.{x}")).unwrap_or_default();
        let d = parts.next().map(|x| format!("{r}.{x}")).unwrap_or_default();
        Self {
            nik: i.nik.clone().unwrap_or_default(),
            parent_nik: i.parent_nik.clone().unwrap_or_default(),
            parent_rel: i
                .parent_rel
                .map(|r| r.code().to_owned())
                .unwrap_or_default(),
            bpjs_no: i.bpjs_no.clone().unwrap_or_default(),
            bpjs_faskes_name: i.bpjs_faskes_name.clone().unwrap_or_default(),
            pronoun: i.pronoun.code().to_owned(),
            full_name: i.full_name.clone(),
            sex: i.sex.code().to_owned(),
            insurance: i.insurance.code().to_owned(),
            dob: i.dob.to_string(),
            age_years: String::new(),
            dob_is_estimated: i.dob_is_estimated.then(|| "on".to_owned()),
            occupation: i.occupation.clone(),
            addr_street: i.addr_street.clone(),
            addr_rt: i.addr_rt.clone().unwrap_or_default(),
            addr_rw: i.addr_rw.clone().unwrap_or_default(),
            province: p,
            regency: r,
            district: d,
            addr_village_code: village,
            addr_postal_code: i.addr_postal_code.clone().unwrap_or_default(),
            head_of_family_name: i.head_of_family_name.clone(),
            head_of_family_occupation: i.head_of_family_occupation.clone(),
            phone: i.phone.clone(),
            emergency_name: i.emergency_name.clone(),
            emergency_relationship: i.emergency_relationship.clone(),
            emergency_phone: i.emergency_phone.clone(),
        }
    }

    /// Validates against SR-03/SR-04. `today` is the practice-local date. Errors are
    /// `(field, message id)`; they never contain the value.
    pub fn validate(&self, today: Date) -> Result<Identity, Vec<(&'static str, &'static str)>> {
        let mut errs: Vec<(&'static str, &'static str)> = vec![];
        let text = |v: &str| v.split_whitespace().collect::<Vec<_>>().join(" ");
        let opt = |v: &str| Some(text(v)).filter(|s| !s.is_empty());
        fn required(
            field: &'static str,
            v: &str,
            max: usize,
            errs: &mut Vec<(&'static str, &'static str)>,
        ) -> String {
            let t = v.split_whitespace().collect::<Vec<_>>().join(" ");
            if t.is_empty() {
                errs.push((field, "err-required"));
            } else if t.chars().count() > max {
                errs.push((field, "err-too-long"));
            }
            t
        }

        let nik = opt(&self.nik).map(|v| digits(&v));
        if let Some(n) = &nik
            && (n.len() != 16 || text(&self.nik).chars().any(|c| !c.is_ascii_digit()))
        {
            errs.push(("nik", "err-nik-format"));
        }
        let parent_nik = opt(&self.parent_nik).map(|v| digits(&v));
        if let Some(n) = &parent_nik
            && (n.len() != 16 || text(&self.parent_nik).chars().any(|c| !c.is_ascii_digit()))
        {
            errs.push(("parent_nik", "err-nik-format"));
        }
        let parent_rel = ParentRel::parse(self.parent_rel.trim());
        let (nik, parent_nik, parent_rel) = match (nik, parent_nik) {
            (Some(n), _) => (Some(n), None, None),
            (None, Some(p)) => {
                if parent_rel.is_none() {
                    errs.push(("parent_rel", "err-required"));
                }
                (None, Some(p), parent_rel)
            }
            (None, None) => {
                errs.push(("nik", "err-nik-or-parent"));
                (None, None, None)
            }
        };
        let bpjs_no = opt(&self.bpjs_no);
        if let Some(b) = &bpjs_no
            && (b.len() != 13 || !b.bytes().all(|c| c.is_ascii_digit()))
        {
            errs.push(("bpjs_no", "err-bpjs-format"));
        }
        let pronoun = Pronoun::parse(self.pronoun.trim());
        if pronoun.is_none() {
            errs.push(("pronoun", "err-required"));
        }
        let full_name = required("full_name", &self.full_name, 200, &mut errs);
        let sex = Sex::parse(self.sex.trim());
        if sex.is_none() {
            errs.push(("sex", "err-required"));
        }
        let insurance = Insurance::parse(self.insurance.trim());
        if insurance.is_none() {
            errs.push(("insurance", "err-required"));
        }

        let mut estimated = self.dob_is_estimated.is_some();
        let dob = match (self.dob.trim(), self.age_years.trim()) {
            ("", "") => {
                errs.push(("dob", "err-required"));
                None
            }
            ("", age) => match age.parse::<i32>() {
                Ok(a) if (0..=130).contains(&a) => {
                    estimated = true;
                    // Same day and month, `a` years back; 29 Feb falls back to 28 Feb.
                    Date::from_calendar_date(today.year() - a, today.month(), today.day())
                        .or_else(|_| {
                            Date::from_calendar_date(today.year() - a, Month::February, 28)
                        })
                        .ok()
                }
                _ => {
                    errs.push(("age_years", "err-age"));
                    None
                }
            },
            (d, _) => match parse_iso_date(d) {
                Some(d) if d > today => {
                    errs.push(("dob", "err-dob-future"));
                    None
                }
                Some(d) if d.year() < 1890 => {
                    errs.push(("dob", "err-dob-format"));
                    None
                }
                Some(d) => Some(d),
                None => {
                    errs.push(("dob", "err-dob-format"));
                    None
                }
            },
        };

        let occupation = required("occupation", &self.occupation, 100, &mut errs);
        let addr_street = required("addr_street", &self.addr_street, 300, &mut errs);
        let addr_rt = opt(&self.addr_rt);
        let addr_rw = opt(&self.addr_rw);
        for (field, v) in [("addr_rt", &addr_rt), ("addr_rw", &addr_rw)] {
            if v.as_ref()
                .is_some_and(|v| v.len() > 3 || !v.bytes().all(|b| b.is_ascii_digit()))
            {
                errs.push((field, "err-rt-rw"));
            }
        }
        let addr_village_code = self.addr_village_code.trim().to_owned();
        if addr_village_code.split('.').count() != 4 {
            errs.push(("addr_village_code", "err-required"));
        }
        let addr_postal_code = opt(&self.addr_postal_code);
        if addr_postal_code
            .as_ref()
            .is_some_and(|v| v.len() != 5 || !v.bytes().all(|b| b.is_ascii_digit()))
        {
            errs.push(("addr_postal_code", "err-postal-code"));
        }
        let head_of_family_name = required(
            "head_of_family_name",
            &self.head_of_family_name,
            200,
            &mut errs,
        );
        let head_of_family_occupation = required(
            "head_of_family_occupation",
            &self.head_of_family_occupation,
            100,
            &mut errs,
        );
        let phone = phone_field("phone", &self.phone, &mut errs);
        let emergency_name = required("emergency_name", &self.emergency_name, 200, &mut errs);
        let emergency_relationship = required(
            "emergency_relationship",
            &self.emergency_relationship,
            100,
            &mut errs,
        );
        let emergency_phone = phone_field("emergency_phone", &self.emergency_phone, &mut errs);
        let bpjs_faskes_name = opt(&self.bpjs_faskes_name);
        if bpjs_faskes_name
            .as_ref()
            .is_some_and(|v| v.chars().count() > 200)
        {
            errs.push(("bpjs_faskes_name", "err-too-long"));
        }

        match (pronoun, sex, insurance, dob) {
            (Some(pronoun), Some(sex), Some(insurance), Some(dob)) if errs.is_empty() => {
                Ok(Identity {
                    nik,
                    parent_nik,
                    parent_rel,
                    bpjs_no,
                    bpjs_faskes_name,
                    pronoun,
                    full_name,
                    sex,
                    insurance,
                    dob,
                    dob_is_estimated: estimated,
                    occupation,
                    addr_street,
                    addr_rt,
                    addr_rw,
                    addr_village_code,
                    addr_postal_code,
                    head_of_family_name,
                    head_of_family_occupation,
                    phone,
                    emergency_name,
                    emergency_relationship,
                    emergency_phone,
                })
            }
            _ => Err(errs),
        }
    }
}

fn phone_field(
    field: &'static str,
    v: &str,
    errs: &mut Vec<(&'static str, &'static str)>,
) -> String {
    if v.trim().is_empty() {
        errs.push((field, "err-required"));
        return String::new();
    }
    match normalize_phone(v) {
        Some(p) => p,
        None => {
            errs.push((field, "err-phone-format"));
            String::new()
        }
    }
}

/// `yyyy-mm-dd` (the date input's value).
pub fn parse_iso_date(s: &str) -> Option<Date> {
    let mut it = s.trim().splitn(3, '-');
    let y: i32 = it.next()?.parse().ok()?;
    let m: u8 = it.next()?.parse().ok()?;
    let d: u8 = it.next()?.parse().ok()?;
    Date::from_calendar_date(y, Month::try_from(m).ok()?, d).ok()
}

/// The practice's local date (WIB, UTC+7).
pub fn today_wib() -> Date {
    OffsetDateTime::now_utc().to_offset(crate::jobs::WIB).date()
}

/// Age in whole years and months at `on` (SR-05).
pub fn age_at(dob: Date, on: Date) -> (i32, i32) {
    let mut months = (on.year() - dob.year()) * 12 + i32::from(u8::from(on.month()))
        - i32::from(u8::from(dob.month()));
    if on.day() < dob.day() {
        months -= 1;
    }
    let months = months.max(0);
    (months / 12, months % 12)
}

/// The encrypted columns of one version.
pub struct Sealed {
    pub nik: Option<(Vec<u8>, Vec<u8>)>,
    pub parent_nik: Option<(Vec<u8>, Vec<u8>)>,
    pub bpjs_no: Option<(Vec<u8>, Vec<u8>)>,
    pub phone: (Vec<u8>, Vec<u8>),
    pub emergency_phone: (Vec<u8>, Vec<u8>),
}

/// Encrypts one `patient_version` identifier and computes its blind index.
pub fn seal_one(
    keys: &Keyring,
    column: &str,
    domain: &str,
    v: &str,
    norm: fn(&str) -> String,
) -> (Vec<u8>, Vec<u8>) {
    (
        keys.encrypt(&format!("patient_version.{column}"), v),
        keys.blind_index(domain, &norm(v)),
    )
}

pub fn seal(keys: &Keyring, i: &Identity) -> Sealed {
    Sealed {
        nik: i
            .nik
            .as_deref()
            .map(|v| seal_one(keys, "nik_enc", NIK_DOMAIN, v, normalize_digits)),
        parent_nik: i
            .parent_nik
            .as_deref()
            .map(|v| seal_one(keys, "parent_nik_enc", NIK_DOMAIN, v, normalize_digits)),
        bpjs_no: i
            .bpjs_no
            .as_deref()
            .map(|v| seal_one(keys, "bpjs_no_enc", BPJS_DOMAIN, v, normalize_digits)),
        phone: seal_one(
            keys,
            "phone_enc",
            PHONE_DOMAIN,
            &i.phone,
            normalize_phone_index,
        ),
        emergency_phone: seal_one(
            keys,
            "emergency_phone_enc",
            PHONE_DOMAIN,
            &i.emergency_phone,
            normalize_phone_index,
        ),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use time::macros::date;

    pub fn form() -> IdentityForm {
        IdentityForm {
            nik: "9901010101010001".into(),
            pronoun: "Tn.".into(),
            full_name: "  Budi   Santoso ".into(),
            sex: "L".into(),
            insurance: "UMUM".into(),
            dob: "1990-05-17".into(),
            occupation: "Guru".into(),
            addr_street: "Jl. Contoh 1".into(),
            addr_village_code: "99.01.01.2001".into(),
            head_of_family_name: "Budi Santoso".into(),
            head_of_family_occupation: "Guru".into(),
            phone: "+62 812-3456-7890".into(),
            emergency_name: "Ani".into(),
            emergency_relationship: "Istri".into(),
            emergency_phone: "0812 3456 7891".into(),
            ..Default::default()
        }
    }

    #[test]
    fn valid_form_is_normalized() {
        let i = form().validate(date!(2026 - 12 - 14)).unwrap();
        assert_eq!(i.full_name, "Budi Santoso");
        assert_eq!(i.phone, "081234567890");
        assert_eq!(i.emergency_phone, "081234567891");
        assert!(!i.dob_is_estimated);
    }

    #[test]
    fn required_fields_and_formats() {
        let today = date!(2026 - 12 - 14);
        let errs = IdentityForm::default().validate(today).err().unwrap();
        let fields: Vec<_> = errs.iter().map(|e| e.0).collect();
        for f in [
            "nik",
            "pronoun",
            "full_name",
            "sex",
            "insurance",
            "dob",
            "occupation",
            "addr_street",
            "addr_village_code",
            "head_of_family_name",
            "head_of_family_occupation",
            "phone",
            "emergency_name",
            "emergency_relationship",
            "emergency_phone",
        ] {
            assert!(fields.contains(&f), "{f} should be required");
        }
        let mut f = form();
        f.nik = "123".into();
        f.bpjs_no = "12345".into();
        f.phone = "0211234567".into();
        let errs = f.validate(today).err().unwrap();
        assert!(errs.contains(&("nik", "err-nik-format")));
        assert!(errs.contains(&("bpjs_no", "err-bpjs-format")));
        assert!(errs.contains(&("phone", "err-phone-format")));
        let mut f = form();
        f.bpjs_no = "0001234567890".into();
        assert_eq!(
            f.validate(today).unwrap().bpjs_no.as_deref(),
            Some("0001234567890")
        );
    }

    #[test]
    fn child_needs_parent_nik_and_relationship() {
        let today = date!(2026 - 12 - 14);
        let mut f = form();
        f.nik.clear();
        f.parent_nik = "9901010101010002".into();
        let errs = f.validate(today).err().unwrap();
        assert_eq!(errs, vec![("parent_rel", "err-required")]);
        f.parent_rel = "mother".into();
        let i = f.validate(today).unwrap();
        assert_eq!(i.nik, None);
        assert_eq!(i.parent_rel, Some(ParentRel::Mother));
    }

    #[test]
    fn estimated_dob_from_age() {
        let mut f = form();
        f.dob.clear();
        f.age_years = "45".into();
        let i = f.validate(date!(2026 - 12 - 14)).unwrap();
        assert_eq!(i.dob, date!(1981 - 12 - 14));
        assert!(i.dob_is_estimated);
        f.age_years = "x".into();
        assert!(f.validate(date!(2026 - 12 - 14)).is_err());
    }

    #[test]
    fn phone_normalization() {
        assert_eq!(
            normalize_phone("0812-3456-789").as_deref(),
            Some("08123456789")
        );
        assert_eq!(
            normalize_phone("628123456789").as_deref(),
            Some("08123456789")
        );
        assert_eq!(
            normalize_phone("(0812) 345.6789").as_deref(),
            Some("08123456789")
        );
        assert_eq!(normalize_phone("0812345"), None);
        assert_eq!(normalize_phone("08123456789012"), None);
        assert_eq!(normalize_phone("abc"), None);
    }

    #[test]
    fn ages() {
        assert_eq!(
            age_at(date!(1990 - 05 - 17), date!(2026 - 05 - 16)),
            (35, 11)
        );
        assert_eq!(
            age_at(date!(1990 - 05 - 17), date!(2026 - 05 - 17)),
            (36, 0)
        );
        assert_eq!(age_at(date!(2026 - 10 - 20), date!(2026 - 12 - 14)), (0, 1));
    }

    #[test]
    fn changed_field_names() {
        let a = form().validate(date!(2026 - 12 - 14)).unwrap();
        let mut b = a.clone();
        b.phone = "081111111111".into();
        b.full_name = "Budi S".into();
        let (a, b) = (
            IdentityForm::from_identity(&a),
            IdentityForm::from_identity(&b),
        );
        assert_eq!(changed_fields(&a, &b), vec!["full_name", "phone"]);
        assert!(changed_fields(&a, &a).is_empty());
    }
}
