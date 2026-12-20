//! Synthetic dataset for development, tests and demos. Everything here is generated:
//! names are combined from short lists, and identifiers use ranges that cannot belong
//! to a real person:
//! - NIK region prefix `99` (no Indonesian province has code 99),
//! - BPJS numbers start with `9999`,
//! - phone numbers start with `0800` (a toll-free prefix, never a personal mobile).
//!
//! The dataset is written as JSON (`dev synth`) or loaded into a database (`dev seed`).

use std::path::Path;

use anyhow::{Context, ensure};
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use serde::Serialize;
use time::macros::{date, datetime};
use time::{Date, Duration, PrimitiveDateTime};

pub const NIK_PREFIX: &str = "99";
pub const BPJS_PREFIX: &str = "9999";
pub const PHONE_PREFIX: &str = "0800";

#[derive(Debug, Serialize)]
pub struct Dataset {
    /// Always true; lets loaders refuse anything else.
    pub synthetic: bool,
    pub seed: u64,
    pub patients: Vec<Patient>,
    pub visits: Vec<Visit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sex {
    Male,
    Female,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Insurance {
    Bpjs,
    General,
}

#[derive(Debug, Serialize)]
pub struct Patient {
    pub patient_no: String,
    pub pronoun: &'static str,
    pub full_name: String,
    pub sex: Sex,
    pub dob: Date,
    pub dob_is_estimated: bool,
    pub insurance_status: Insurance,
    /// Own NIK; `None` for young children, who carry a parent's NIK instead (D-058).
    pub nik: Option<String>,
    pub parent_nik: Option<String>,
    pub parent_nik_relationship: Option<&'static str>,
    pub bpjs_no: Option<String>,
    pub occupation: &'static str,
    pub address_street: String,
    pub head_of_family_name: String,
    pub head_of_family_occupation: &'static str,
    pub phone: String,
    pub emergency_contact_name: String,
    pub emergency_contact_relationship: &'static str,
    pub emergency_contact_phone: String,
}

impl Patient {
    /// The registration form for this patient, living in `village` (a region code).
    pub fn identity_form(&self, village: &str) -> crate::patients::identity::IdentityForm {
        crate::patients::identity::IdentityForm {
            nik: self.nik.clone().unwrap_or_default(),
            parent_nik: self.parent_nik.clone().unwrap_or_default(),
            parent_rel: self.parent_nik_relationship.unwrap_or_default().to_owned(),
            bpjs_no: self.bpjs_no.clone().unwrap_or_default(),
            pronoun: self.pronoun.to_owned(),
            full_name: self.full_name.clone(),
            sex: match self.sex {
                Sex::Male => "L",
                Sex::Female => "P",
            }
            .to_owned(),
            insurance: match self.insurance_status {
                Insurance::Bpjs => "BPJS",
                Insurance::General => "UMUM",
            }
            .to_owned(),
            dob: self.dob.to_string(),
            dob_is_estimated: self.dob_is_estimated.then(|| "on".to_owned()),
            occupation: self.occupation.to_owned(),
            addr_street: self.address_street.clone(),
            addr_village_code: village.to_owned(),
            head_of_family_name: self.head_of_family_name.clone(),
            head_of_family_occupation: self.head_of_family_occupation.to_owned(),
            phone: self.phone.clone(),
            emergency_name: self.emergency_contact_name.clone(),
            emergency_relationship: self.emergency_contact_relationship.to_owned(),
            emergency_phone: self.emergency_contact_phone.clone(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Visit {
    pub visit_no: u32,
    pub patient_no: String,
    pub visit_at: PrimitiveDateTime,
    pub insurance_status: Insurance,
    pub complaint: &'static str,
    pub diagnoses: Vec<Coded>,
    pub procedures: Vec<Coded>,
}

#[derive(Debug, Serialize)]
pub struct Coded {
    pub code: &'static str,
    /// FDI tooth numbers.
    pub teeth: Vec<u8>,
}

const MALE_NAMES: &[&str] = &[
    "Adi", "Agus", "Andi", "Arif", "Bagus", "Bayu", "Dedi", "Dimas", "Eko", "Fajar", "Gilang",
    "Hadi", "Hendra", "Imam", "Joko", "Kurnia", "Lukman", "Made", "Nanda", "Oka", "Putra", "Rizky",
    "Slamet", "Taufik", "Wahyu", "Yoga",
];
const FEMALE_NAMES: &[&str] = &[
    "Ani", "Ayu", "Bunga", "Citra", "Dewi", "Dian", "Endah", "Fitri", "Gita", "Indah", "Intan",
    "Lestari", "Maya", "Nia", "Novi", "Putri", "Rani", "Ratna", "Sari", "Tari", "Wulan", "Yuni",
];
const FAMILY_NAMES: &[&str] = &[
    "Pratama",
    "Saputra",
    "Wijaya",
    "Hidayat",
    "Kusuma",
    "Nugroho",
    "Setiawan",
    "Permana",
    "Rahmawati",
    "Purnama",
    "Santika",
    "Halim",
    "Gunawan",
    "Utami",
    "Wibowo",
    "Maharani",
];
const OCCUPATIONS: &[&str] = &[
    "Wiraswasta",
    "Karyawan swasta",
    "PNS",
    "Guru",
    "Petani",
    "Pedagang",
    "Ibu rumah tangga",
    "Buruh",
    "Mahasiswa",
    "Pensiunan",
];
const STREETS: &[&str] = &[
    "Jl. Melati",
    "Jl. Kenanga",
    "Jl. Mawar",
    "Jl. Cempaka",
    "Jl. Flamboyan",
    "Jl. Anggrek",
    "Jl. Dahlia",
    "Jl. Teratai",
];
const COMPLAINTS: &[&str] = &[
    "Gigi berlubang",
    "Gigi sakit saat makan",
    "Gusi berdarah saat sikat gigi",
    "Ingin membersihkan karang gigi",
    "Gigi goyang",
    "Kontrol",
    "Gigi ngilu saat minum dingin",
];
/// (ICD-10 diagnosis, ICD-9-CM procedure) pairs that make clinical sense together.
const CASES: &[(&str, &str)] = &[
    ("K02.1", "23.2"),  // caries of dentine → restoration by filling
    ("K04.0", "23.70"), // pulpitis → root canal
    ("K04.7", "23.09"), // periapical abscess → extraction
    ("K05.1", "96.54"), // chronic gingivitis → scaling and polishing
    ("K03.6", "96.54"), // deposits (calculus) → scaling and polishing
    ("K08.1", "23.09"), // tooth loss / extraction of remaining root
];
const PERMANENT_TEETH: &[u8] = &[
    11, 12, 13, 14, 15, 16, 17, 18, 21, 22, 23, 24, 25, 26, 27, 28, 31, 32, 33, 34, 35, 36, 37, 38,
    41, 42, 43, 44, 45, 46, 47, 48,
];
const PRIMARY_TEETH: &[u8] = &[
    51, 52, 53, 54, 55, 61, 62, 63, 64, 65, 71, 72, 73, 74, 75, 81, 82, 83, 84, 85,
];

const TODAY: Date = date!(2026 - 12 - 13);

pub fn generate(patients: usize, visits: usize, seed: u64) -> anyhow::Result<Dataset> {
    ensure!(
        patients > 0 || visits == 0,
        "visits need at least one patient"
    );
    let mut rng = StdRng::seed_from_u64(seed);
    let patients: Vec<Patient> = (1..=patients).map(|n| patient(&mut rng, n)).collect();
    let mut visits: Vec<Visit> = (0..visits)
        .map(|_| {
            let p = patients.choose(&mut rng).expect("non-empty");
            visit(&mut rng, p)
        })
        .collect();
    visits.sort_by_key(|v| v.visit_at);
    for (i, v) in visits.iter_mut().enumerate() {
        v.visit_no = u32::try_from(i + 1)?;
    }
    Ok(Dataset {
        synthetic: true,
        seed,
        patients,
        visits,
    })
}

pub fn write(dataset: &Dataset, out: &Path) -> anyhow::Result<()> {
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let json = serde_json::to_vec_pretty(dataset)?;
    std::fs::write(out, json).with_context(|| format!("write {}", out.display()))?;
    Ok(())
}

fn pick<T: Copy>(rng: &mut StdRng, items: &[T]) -> T {
    *items.choose(rng).expect("non-empty list")
}

fn digits(rng: &mut StdRng, n: usize) -> String {
    (0..n)
        .map(|_| char::from(b'0' + rng.random_range(0..10u8)))
        .collect()
}

/// NIK: 6-digit region (prefix 99), birth date DDMMYY with 40 added to the day for
/// women, 4-digit serial.
fn nik(rng: &mut StdRng, dob: Date, sex: Sex) -> String {
    let day = dob.day() + if sex == Sex::Female { 40 } else { 0 };
    format!(
        "{NIK_PREFIX}{}{day:02}{:02}{:02}{}",
        digits(rng, 4),
        u8::from(dob.month()),
        dob.year() % 100,
        digits(rng, 4)
    )
}

fn phone(rng: &mut StdRng) -> String {
    format!("{PHONE_PREFIX}{}", digits(rng, 8))
}

fn age_on(dob: Date, on: Date) -> i32 {
    let mut age = on.year() - dob.year();
    if (on.month() as u8, on.day()) < (dob.month() as u8, dob.day()) {
        age -= 1;
    }
    age
}

fn patient(rng: &mut StdRng, n: usize) -> Patient {
    let sex = if rng.random_bool(0.5) {
        Sex::Male
    } else {
        Sex::Female
    };
    let dob = date!(1940 - 01 - 01) + Duration::days(rng.random_range(0..31_000));
    let age = age_on(dob, TODAY);
    let given = pick(
        rng,
        if sex == Sex::Male {
            MALE_NAMES
        } else {
            FEMALE_NAMES
        },
    );
    let family = pick(rng, FAMILY_NAMES);
    let full_name = format!("{given} {family}");
    let pronoun = match (sex, age) {
        (_, 0..=1) => "By.",
        (_, 2..=11) => "An.",
        (Sex::Male, 12..=24) => "Sdr.",
        (Sex::Female, 12..=24) => "Nn.",
        (Sex::Male, _) => "Tn.",
        (Sex::Female, _) => "Ny.",
    };
    let insurance_status = if rng.random_bool(0.6) {
        Insurance::Bpjs
    } else {
        Insurance::General
    };
    let head_given = pick(rng, MALE_NAMES);
    let head_of_family_name = if age >= 25 && sex == Sex::Male {
        full_name.clone()
    } else {
        format!("{head_given} {family}")
    };
    // Children under 5 have no NIK yet: record a parent's NIK instead (D-058).
    let (own_nik, parent_nik, parent_rel) = if age < 5 {
        let mother_dob = dob - Duration::days(365 * 28);
        (
            None,
            Some(nik(rng, mother_dob, Sex::Female)),
            Some("mother"),
        )
    } else {
        (Some(nik(rng, dob, sex)), None, None)
    };
    let occupation = match age {
        0..=5 => "Belum bekerja",
        6..=18 => "Pelajar",
        _ => pick(rng, OCCUPATIONS),
    };
    Patient {
        patient_no: format!("P_{n}"),
        pronoun,
        full_name,
        sex,
        dob,
        dob_is_estimated: age >= 60 && rng.random_bool(0.2),
        insurance_status,
        nik: own_nik,
        parent_nik,
        parent_nik_relationship: parent_rel,
        bpjs_no: (insurance_status == Insurance::Bpjs)
            .then(|| format!("{BPJS_PREFIX}{}", digits(rng, 9))),
        occupation,
        address_street: format!("{} No. {}", pick(rng, STREETS), rng.random_range(1..200)),
        head_of_family_name,
        head_of_family_occupation: pick(rng, OCCUPATIONS),
        phone: phone(rng),
        emergency_contact_name: format!("{} {family}", pick(rng, FEMALE_NAMES)),
        emergency_contact_relationship: pick(
            rng,
            &["Istri", "Suami", "Ibu", "Ayah", "Anak", "Saudara"],
        ),
        emergency_contact_phone: phone(rng),
    }
}

fn visit(rng: &mut StdRng, p: &Patient) -> Visit {
    let start = datetime!(2024-01-02 08:00);
    let day = Duration::days(rng.random_range(0..1076));
    let minutes = Duration::minutes(rng.random_range(0..(10 * 60)));
    let teeth_pool = if age_on(p.dob, TODAY) < 12 {
        PRIMARY_TEETH
    } else {
        PERMANENT_TEETH
    };
    let (dx, px) = pick(rng, CASES);
    let teeth = vec![pick(rng, teeth_pool)];
    Visit {
        visit_no: 0,
        patient_no: p.patient_no.clone(),
        visit_at: start + day + minutes,
        insurance_status: p.insurance_status,
        complaint: pick(rng, COMPLAINTS),
        diagnoses: vec![Coded {
            code: dx,
            teeth: teeth.clone(),
        }],
        procedures: vec![Coded { code: px, teeth }],
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn all_digits(s: &str) -> bool {
        s.bytes().all(|b| b.is_ascii_digit())
    }

    #[test]
    fn generates_requested_counts() {
        let d = generate(1000, 3000, 7).unwrap();
        assert!(d.synthetic);
        assert_eq!(d.patients.len(), 1000);
        assert_eq!(d.visits.len(), 3000);
    }

    #[test]
    fn identifiers_use_ranges_no_real_person_has() {
        let d = generate(1000, 0, 7).unwrap();
        for p in &d.patients {
            for nik in p.nik.iter().chain(p.parent_nik.iter()) {
                assert_eq!(nik.len(), 16);
                assert!(all_digits(nik) && nik.starts_with(NIK_PREFIX));
            }
            assert!(
                p.nik.is_some() != p.parent_nik.is_some(),
                "own NIK xor parent NIK"
            );
            if let Some(b) = &p.bpjs_no {
                assert_eq!(b.len(), 13);
                assert!(all_digits(b) && b.starts_with(BPJS_PREFIX));
            }
            assert_eq!(p.bpjs_no.is_some(), p.insurance_status == Insurance::Bpjs);
            for ph in [&p.phone, &p.emergency_contact_phone] {
                assert!(all_digits(ph) && ph.starts_with(PHONE_PREFIX) && ph.len() == 12);
            }
        }
    }

    #[test]
    fn nik_encodes_birth_date_and_sex() {
        let mut rng = StdRng::seed_from_u64(1);
        let n = nik(&mut rng, date!(1990 - 03 - 07), Sex::Female);
        assert_eq!(&n[6..12], "470390");
        let n = nik(&mut rng, date!(2001 - 11 - 25), Sex::Male);
        assert_eq!(&n[6..12], "251101");
    }

    #[test]
    fn patient_numbers_unique_and_visits_reference_patients() {
        let d = generate(200, 1000, 3).unwrap();
        let nos: HashSet<_> = d.patients.iter().map(|p| p.patient_no.as_str()).collect();
        assert_eq!(nos.len(), d.patients.len());
        for (i, v) in d.visits.iter().enumerate() {
            assert!(nos.contains(v.patient_no.as_str()));
            assert_eq!(v.visit_no as usize, i + 1);
            assert!(v.visit_at.date() < TODAY);
        }
        assert!(d.visits.windows(2).all(|w| w[0].visit_at <= w[1].visit_at));
    }

    #[test]
    fn same_seed_same_dataset() {
        let a = serde_json::to_string(&generate(50, 100, 42).unwrap()).unwrap();
        let b = serde_json::to_string(&generate(50, 100, 42).unwrap()).unwrap();
        let c = serde_json::to_string(&generate(50, 100, 43).unwrap()).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn children_get_primary_teeth_and_parent_nik() {
        let d = generate(1000, 3000, 9).unwrap();
        let young: HashSet<_> = d
            .patients
            .iter()
            .filter(|p| age_on(p.dob, TODAY) < 12)
            .map(|p| p.patient_no.as_str())
            .collect();
        assert!(!young.is_empty());
        for v in d
            .visits
            .iter()
            .filter(|v| young.contains(v.patient_no.as_str()))
        {
            assert!(
                v.diagnoses[0]
                    .teeth
                    .iter()
                    .all(|t| PRIMARY_TEETH.contains(t))
            );
        }
        for p in d.patients.iter().filter(|p| age_on(p.dob, TODAY) < 5) {
            assert!(p.nik.is_none() && p.parent_nik.is_some());
        }
    }
}
