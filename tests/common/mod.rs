//! A fresh, migrated database per test, reached as both roles.
//! Needs the dev database (`scripts/dev-db.sh up`) or the CI service, and the
//! `DATABASE_URL` / `DATABASE_OWNER_URL` variables (from `.env` locally).
#![allow(dead_code, clippy::unwrap_used)]

use std::str::FromStr;

use rand::RngExt;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};

pub struct TestDb {
    pub name: String,
    pub owner: PgPool,
    pub app: PgPool,
    owner_base: PgConnectOptions,
}

fn env_url(key: &str) -> String {
    let _ = dotenvy::dotenv();
    std::env::var(key).unwrap_or_else(|_| {
        panic!("{key} is not set: start the dev database (scripts/dev-db.sh up) and copy .env.example to .env")
    })
}

impl TestDb {
    /// Creates an empty database (no migrations applied).
    pub async fn empty() -> Self {
        let owner_base = PgConnectOptions::from_str(&env_url("DATABASE_OWNER_URL")).unwrap();
        let app_base = PgConnectOptions::from_str(&env_url("DATABASE_URL")).unwrap();
        let suffix: u64 = rand::rng().random();
        let name = format!("dentalicord_test_{suffix:016x}");

        let mut admin = PgConnection::connect_with(&owner_base).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(r#"CREATE DATABASE "{name}""#)))
            .execute(&mut admin)
            .await
            .unwrap();
        admin.close().await.unwrap();

        let owner = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(owner_base.clone().database(&name))
            .await
            .unwrap();
        let app = PgPoolOptions::new()
            .max_connections(6)
            .connect_with(app_base.database(&name))
            .await
            .unwrap();
        Self {
            name,
            owner,
            app,
            owner_base,
        }
    }

    /// Creates a database and applies all migrations as the owner.
    pub async fn migrated() -> Self {
        let db = Self::empty().await;
        dentalicord::db::MIGRATOR.run(&db.owner).await.unwrap();
        db
    }

    /// Owner connection URL for this test database.
    pub fn owner_url(&self) -> String {
        let mut url = env_url("DATABASE_OWNER_URL");
        let slash = url.rfind('/').unwrap();
        url.truncate(slash + 1);
        url.push_str(&self.name);
        url
    }

    pub async fn drop(self) {
        self.owner.close().await;
        self.app.close().await;
        let mut admin = PgConnection::connect_with(&self.owner_base).await.unwrap();
        // A closed pool's backends can take a moment to exit, and the owner role may not
        // terminate the runtime role's backends: retry until they are gone.
        for attempt in 0.. {
            let r = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#,
                self.name
            )))
            .execute(&mut admin)
            .await;
            match r {
                Ok(_) => break,
                Err(e) if attempt < 50 && sqlstate(&e).as_deref() == Some("42501") => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(e) => panic!("dropping {}: {e}", self.name),
            }
        }
    }
}

/// The SQLSTATE of a failed statement, for asserting on permission errors.
pub fn sqlstate(err: &sqlx::Error) -> Option<String> {
    err.as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.into_owned())
}

/// A fresh path for a key file in a unique temporary directory (not created).
pub fn temp_key_path() -> std::path::PathBuf {
    let n: u64 = rand::rng().random();
    std::env::temp_dir()
        .join(format!("dentalicord-test-{n:016x}"))
        .join("field.keys")
}

/// A browser-like client for the router: keeps cookies and the last CSRF token seen.
pub struct Client {
    app: axum::Router,
    cookies: std::collections::BTreeMap<String, String>,
    pub csrf: Option<String>,
}

pub struct Resp {
    pub status: axum::http::StatusCode,
    pub location: Option<String>,
    pub body: String,
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
}

impl Resp {
    pub fn redirects_to(&self, to: &str) -> bool {
        self.status == axum::http::StatusCode::SEE_OTHER && self.location.as_deref() == Some(to)
    }
}

impl Client {
    pub fn new(state: dentalicord::web::AppState) -> Self {
        Self {
            app: dentalicord::web::router(state),
            cookies: Default::default(),
            csrf: None,
        }
    }

    pub fn has_cookie(&self, name: &str) -> bool {
        self.cookies.contains_key(name)
    }

    pub async fn request(&mut self, method: &str, path: &str, form: Option<String>) -> Resp {
        match form {
            Some(f) => {
                self.raw(
                    method,
                    path,
                    &[("content-type", "application/x-www-form-urlencoded")],
                    f.into_bytes(),
                )
                .await
            }
            None => self.raw(method, path, &[], vec![]).await,
        }
    }

    /// Any request: extra headers and a raw body (JSON, multipart).
    pub async fn raw(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Resp {
        use axum::body::Body;
        use tower::ServiceExt;
        let mut req = axum::http::Request::builder().method(method).uri(path);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if !self.cookies.is_empty() {
            let c: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header("cookie", c.join("; "));
        }
        let body = Body::from(body);
        let res = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        for v in res.headers().get_all("set-cookie") {
            let v = v.to_str().unwrap();
            let (kv, attrs) = v.split_once(';').unwrap_or((v, ""));
            let (k, val) = kv.split_once('=').unwrap();
            if attrs.contains("Max-Age=0") {
                self.cookies.remove(k);
            } else {
                self.cookies.insert(k.to_owned(), val.to_owned());
            }
        }
        let status = res.status();
        let content_type = res
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned());
        let location = res
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_owned());
        let bytes = axum::body::to_bytes(res.into_body(), 64 << 20)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(i) = body.find(r#"name="csrf" value=""#) {
            let rest = &body[i + r#"name="csrf" value=""#.len()..];
            self.csrf = Some(rest[..rest.find('"').unwrap()].to_owned());
        }
        Resp {
            status,
            location,
            body,
            bytes: bytes.to_vec(),
            content_type,
        }
    }

    pub async fn get(&mut self, path: &str) -> Resp {
        self.request("GET", path, None).await
    }

    /// Posts a form with the current CSRF token added.
    pub async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let mut f = form_urlencoded::Serializer::new(String::new());
        if let Some(c) = &self.csrf {
            f.append_pair("csrf", c);
        }
        for (k, v) in fields {
            f.append_pair(k, v);
        }
        self.request("POST", path, Some(f.finish())).await
    }

    /// Logs in and, like a browser, follows the redirects (picking up the session's CSRF
    /// token). Returns the response to the login POST.
    pub async fn login(&mut self, username: &str, password: &str) -> Resp {
        self.get("/login").await;
        let r = self
            .post("/login", &[("username", username), ("password", password)])
            .await;
        let mut next = r.location.clone();
        for _ in 0..3 {
            let Some(to) = next else { break };
            next = self.get(&to).await.location;
        }
        r
    }
}

/// App state over the test database's runtime pool, with fresh field keys.
pub fn state(db: &TestDb) -> dentalicord::web::AppState {
    dentalicord::web::AppState {
        db: db.app.clone(),
        keys: std::sync::Arc::new(dentalicord::crypto::Keyring::generate()),
        files: dentalicord::files::Files::new(std::sync::Arc::new(
            object_store::memory::InMemory::new(),
        )),
    }
}

/// Creates a user directly; returns the id.
pub async fn add_user(
    db: &TestDb,
    username: &str,
    role: dentalicord::auth::Role,
    password: &str,
    must_change_password: bool,
) -> i64 {
    use dentalicord::auth::{ClientInfo, users};
    let mut conn = db.app.acquire().await.unwrap();
    users::create(
        &mut conn,
        None,
        &ClientInfo::default(),
        &users::NewUser {
            username,
            display_name: &format!("Test {username}"),
            role,
            password,
            must_change_password,
        },
    )
    .await
    .unwrap()
    .unwrap()
}

/// Records "no known allergies" for a patient that has no allergy status yet: a visit
/// cannot be finalized while the allergies were never asked.
pub async fn allergies_asked(db: &TestDb, patient: i64) {
    sqlx::query(
        "INSERT INTO patient_allergy_status (patient_id, status)
         SELECT $1, 'none_known'
         WHERE NOT EXISTS (SELECT 1 FROM patient_allergy_status WHERE patient_id = $1)",
    )
    .bind(patient)
    .execute(&db.owner)
    .await
    .unwrap();
}

/// A tiny synthetic region tree (codes under the unused province `99`).
pub const VILLAGE: &str = "99.01.01.2001";

pub async fn add_regions(db: &TestDb) {
    sqlx::query(
        "INSERT INTO region (code, name, level, parent_code, dataset_version) VALUES
           ('99', 'Provinsi Uji', 'province', NULL, 'test'),
           ('99.01', 'Kabupaten Uji', 'regency', '99', 'test'),
           ('99.01.01', 'Kecamatan Uji', 'district', '99.01', 'test'),
           ('99.01.01.2001', 'Desa Uji Satu', 'village', '99.01.01', 'test'),
           ('99.01.01.2002', 'Desa Uji Dua', 'village', '99.01.01', 'test')",
    )
    .execute(&db.owner)
    .await
    .unwrap();
}

/// A valid registration form from a synthetic patient.
pub fn form_from(
    p: &dentalicord::dev::synth::Patient,
) -> dentalicord::patients::identity::IdentityForm {
    use dentalicord::dev::synth::{Insurance, Sex};
    dentalicord::patients::identity::IdentityForm {
        nik: p.nik.clone().unwrap_or_default(),
        parent_nik: p.parent_nik.clone().unwrap_or_default(),
        parent_rel: p.parent_nik_relationship.unwrap_or_default().to_owned(),
        bpjs_no: p.bpjs_no.clone().unwrap_or_default(),
        pronoun: p.pronoun.to_owned(),
        full_name: p.full_name.clone(),
        sex: match p.sex {
            Sex::Male => "L",
            Sex::Female => "P",
        }
        .to_owned(),
        insurance: match p.insurance_status {
            Insurance::Bpjs => "BPJS",
            Insurance::General => "UMUM",
        }
        .to_owned(),
        dob: p.dob.to_string(),
        dob_is_estimated: p.dob_is_estimated.then(|| "on".to_owned()),
        occupation: p.occupation.to_owned(),
        addr_street: p.address_street.clone(),
        addr_village_code: VILLAGE.to_owned(),
        head_of_family_name: p.head_of_family_name.clone(),
        head_of_family_occupation: p.head_of_family_occupation.to_owned(),
        phone: p.phone.clone(),
        emergency_name: p.emergency_contact_name.clone(),
        emergency_relationship: p.emergency_contact_relationship.to_owned(),
        emergency_phone: p.emergency_contact_phone.clone(),
        ..Default::default()
    }
}

/// The form as `(name, value)` pairs for an HTTP POST.
pub fn form_fields(
    f: &dentalicord::patients::identity::IdentityForm,
) -> Vec<(&'static str, String)> {
    let mut v = vec![
        ("nik", f.nik.clone()),
        ("parent_nik", f.parent_nik.clone()),
        ("parent_rel", f.parent_rel.clone()),
        ("bpjs_no", f.bpjs_no.clone()),
        ("bpjs_faskes_name", f.bpjs_faskes_name.clone()),
        ("pronoun", f.pronoun.clone()),
        ("full_name", f.full_name.clone()),
        ("sex", f.sex.clone()),
        ("insurance", f.insurance.clone()),
        ("dob", f.dob.clone()),
        ("age_years", f.age_years.clone()),
        ("occupation", f.occupation.clone()),
        ("addr_street", f.addr_street.clone()),
        ("addr_rt", f.addr_rt.clone()),
        ("addr_rw", f.addr_rw.clone()),
        ("province", "99".to_owned()),
        ("regency", "99.01".to_owned()),
        ("district", "99.01.01".to_owned()),
        ("addr_village_code", f.addr_village_code.clone()),
        ("addr_postal_code", f.addr_postal_code.clone()),
        ("head_of_family_name", f.head_of_family_name.clone()),
        (
            "head_of_family_occupation",
            f.head_of_family_occupation.clone(),
        ),
        ("phone", f.phone.clone()),
        ("emergency_name", f.emergency_name.clone()),
        ("emergency_relationship", f.emergency_relationship.clone()),
        ("emergency_phone", f.emergency_phone.clone()),
    ];
    if f.dob_is_estimated.is_some() {
        v.push(("dob_is_estimated", "on".to_owned()));
    }
    v
}

pub async fn user(db: &TestDb, id: i64) -> dentalicord::auth::User {
    dentalicord::auth::users::by_id(&db.app, id)
        .await
        .unwrap()
        .unwrap()
}

/// An Admin with 2FA already on, logged in through the second factor.
pub async fn admin_client(
    db: &TestDb,
    st: &dentalicord::web::AppState,
    username: &str,
    password: &str,
) -> (Client, i64) {
    use dentalicord::auth::{Role, totp, users};
    let id = add_user(db, username, Role::Admin, password, false).await;
    users::begin_totp_enrolment(&st.db, &st.keys, id)
        .await
        .unwrap();
    sqlx::query("UPDATE app_user SET totp_enabled = true WHERE id = $1")
        .bind(id)
        .execute(&db.owner)
        .await
        .unwrap();
    let secret = users::totp_secret(&st.db, &st.keys, id)
        .await
        .unwrap()
        .unwrap();
    let mut c = Client::new(st.clone());
    assert!(c.login(username, password).await.redirects_to("/login/2fa"));
    let code = totp::current_code(&secret, users::unix_now()).unwrap();
    assert!(
        c.post("/login/2fa", &[("code", &code)])
            .await
            .redirects_to("/")
    );
    c.get("/").await;
    (c, id)
}
