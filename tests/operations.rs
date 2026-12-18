//! M6 (software part, D-088): backup records and the off-site warning (criterion 6), the
//! restore check (criterion 4, run against a test database), full export (criterion 7),
//! revoking sessions, the Operations page, SOP printing, the audit log viewer, the web app
//! manifest and rollback-tolerant migrations.
#![allow(clippy::unwrap_used)]

mod common;

use std::io::Read as _;

use axum::http::StatusCode;
use common::{Client, TestDb, add_regions, add_user, admin_client, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role, User};
use dentalicord::backup::{self, Kind, NewRun, Status, Target};
use dentalicord::patients::identity::today_wib;
use dentalicord::web::AppState;
use time::{Duration, OffsetDateTime};

const PW: &str = "kopi susu di teras";

struct Setup {
    db: TestDb,
    st: AppState,
    admin: Client,
    admin_user: User,
    asst: Client,
    sari: User,
}

async fn setup() -> Setup {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let (admin, admin_id) = admin_client(&db, &st, "drg.ayu", PW).await;
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut asst = Client::new(st.clone());
    asst.login("sari", PW).await;
    Setup {
        admin_user: user(&db, admin_id).await,
        sari: user(&db, sari).await,
        db,
        st,
        admin,
        asst,
    }
}

async fn patient(s: &Setup, seed: u64) -> (i64, dentalicord::dev::synth::Patient) {
    let p = dentalicord::dev::synth::generate(1, 0, seed)
        .unwrap()
        .patients
        .remove(0);
    let i = form_from(&p).validate(today_wib()).unwrap();
    let mut tx = s.st.db.begin().await.unwrap();
    let (id, _) =
        dentalicord::patients::create(&mut tx, &s.st.keys, &s.sari, &ClientInfo::default(), &i)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    (id, p)
}

fn run(target: Target, status: Status, finished_ago: Duration) -> NewRun {
    let finished = OffsetDateTime::now_utc() - finished_ago;
    NewRun {
        kind: Kind::Backup,
        target,
        status,
        started_at: finished - Duration::minutes(1),
        finished_at: finished,
        snapshot_id: (status == Status::Ok).then(|| "0a1b2c3d4e5f".to_owned()),
        bytes: Some(2048),
        error_kind: (status == Status::Failed).then(|| "restic_backup".to_owned()),
    }
}

async fn record(s: &Setup, r: NewRun) {
    let mut conn = s.db.owner.acquire().await.unwrap();
    backup::record(&mut conn, &r).await.unwrap();
}

const NEVER: &str = "Belum ada cadangan di luar praktik yang tercatat";
const STALE: &str = "Cadangan terakhir di luar praktik sudah lebih dari 3 jam";

#[tokio::test]
async fn dashboard_warns_when_the_offsite_backup_is_older_than_three_hours() {
    let mut s = setup().await;
    // Never backed up.
    assert!(s.admin.get("/").await.body.contains(NEVER));
    // Assistants are not shown backup state.
    let home = s.asst.get("/").await.body;
    assert!(!home.contains(NEVER) && !home.contains(STALE));

    // A local backup does not count; an off-site one 3 h 5 min ago is too old.
    record(&s, run(Target::Local, Status::Ok, Duration::minutes(5))).await;
    record(&s, run(Target::Offsite, Status::Ok, Duration::minutes(185))).await;
    let body = s.admin.get("/").await.body;
    assert!(body.contains(STALE) && !body.contains(NEVER));
    // A recent failure does not clear the warning.
    record(
        &s,
        run(Target::Offsite, Status::Failed, Duration::minutes(2)),
    )
    .await;
    assert!(s.admin.get("/").await.body.contains(STALE));
    // A recent success does.
    record(&s, run(Target::Offsite, Status::Ok, Duration::minutes(10))).await;
    let body = s.admin.get("/").await.body;
    assert!(!body.contains(STALE) && !body.contains(NEVER));

    // Every recorded run is audited, without an actor.
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'backup' AND entity_type = 'backup_run'
           AND user_id IS NULL",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert_eq!(n, 4);
    // backup_run is insert-only; the runtime role cannot write it at all.
    let err = sqlx::query("UPDATE backup_run SET status = 'ok'")
        .execute(&s.db.owner)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("insert-only") || common::sqlstate(&err).is_some());
    assert!(
        sqlx::query(
            "INSERT INTO backup_run (kind, target, status, started_at, finished_at)
                     VALUES ('backup', 'offsite', 'ok', now(), now())"
        )
        .execute(&s.db.app)
        .await
        .is_err()
    );

    // The Operations page lists the runs and the failure's error kind.
    let ops = s.admin.get("/operations").await;
    assert_eq!(ops.status, StatusCode::OK);
    assert!(ops.body.contains("restic_backup") && ops.body.contains("0a1b2c3d4e5f"));
    assert_eq!(
        s.asst.get("/operations").await.status,
        StatusCode::FORBIDDEN
    );
    s.db.drop().await;
}

#[tokio::test]
async fn operations_page_shows_dead_jobs() {
    let mut s = setup().await;
    sqlx::query(
        "INSERT INTO job (kind, status, attempts, last_error_kind, finished_at)
         VALUES ('orphan_sweep', 'dead', 8, 'io_error', now())",
    )
    .execute(&s.db.owner)
    .await
    .unwrap();
    let body = s.admin.get("/operations").await.body;
    assert!(body.contains("orphan_sweep") && body.contains("io_error"));
    s.db.drop().await;
}

#[tokio::test]
async fn sops_and_paper_form_print_as_pdf_and_are_audited() {
    let mut s = setup().await;
    {
        let mut conn = s.st.db.acquire().await.unwrap();
        let mut f = dentalicord::settings::get(&mut conn).await.unwrap().form;
        f.dentist_name = "drg. Ayu Contoh".into();
        f.backup_offsite_provider = "Penyedia Uji".into();
        f.key_holders = "drg. Ayu Contoh, Pengembang Uji".into();
        let out = dentalicord::settings::save(&mut conn, &s.admin_user, &ClientInfo::default(), &f)
            .await
            .unwrap();
        assert!(matches!(out, dentalicord::settings::SaveOutcome::Saved));
    }
    for doc in ["access-sop", "backup-sop", "paper-form"] {
        let r = s.admin.get(&format!("/operations/print/{doc}")).await;
        assert_eq!(r.status, StatusCode::OK, "{doc}");
        assert_eq!(r.content_type.as_deref(), Some("application/pdf"));
        assert!(r.bytes.starts_with(b"%PDF-"));
        assert_eq!(
            s.asst.get(&format!("/operations/print/{doc}")).await.status,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        s.admin.get("/operations/print/other").await.status,
        StatusCode::NOT_FOUND
    );
    let printed: Vec<String> =
        sqlx::query_scalar("SELECT entity_type FROM audit_log WHERE action = 'print' ORDER BY id")
            .fetch_all(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(printed, ["sop_access", "sop_backup", "paper_form"]);
    // The settings change itself names the two new fields.
    let fields: serde_json::Value = sqlx::query_scalar(
        "SELECT changed_fields FROM audit_log WHERE entity_type = 'practice_settings'
         ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    let fields = fields.to_string();
    assert!(fields.contains("backup_offsite_provider") && fields.contains("key_holders"));
    s.db.drop().await;
}

#[tokio::test]
async fn audit_log_viewer_filters_and_pages() {
    let mut s = setup().await;
    let (pid, _) = patient(&s, 7).await;
    let patient_no: String = sqlx::query_scalar("SELECT patient_no FROM patient WHERE id = $1")
        .bind(pid)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    s.admin.get(&format!("/patients/{pid}")).await;

    let all = s.admin.get("/audit").await;
    assert_eq!(all.status, StatusCode::OK);
    assert!(all.body.contains(&patient_no));
    assert_eq!(s.asst.get("/audit").await.status, StatusCode::FORBIDDEN);

    // By action: only logins.
    let logins = s.admin.get("/audit?action=login").await.body;
    assert!(logins.contains("<td>Masuk</td>") && !logins.contains("<td>Buat</td>"));
    // By patient number (case-insensitive input).
    let by_patient = s
        .admin
        .get(&format!("/audit?patient={}", patient_no.to_lowercase()))
        .await
        .body;
    assert!(by_patient.contains(&format!(">{patient_no}<")));
    assert!(!by_patient.contains("<td>Masuk</td>"));
    // By user: Sari registered the patient.
    let by_user = s
        .admin
        .get(&format!("/audit?user={}&action=create", s.sari.id))
        .await
        .body;
    assert!(by_user.contains(&format!(">{patient_no}<")));
    let by_admin = s
        .admin
        .get(&format!("/audit?user={}&action=create", s.admin_user.id))
        .await
        .body;
    assert!(!by_admin.contains(&format!(">{patient_no}<")));
    // Dates: today includes everything, tomorrow nothing; a bad date is reported.
    let today = today_wib();
    let tomorrow = today.next_day().unwrap();
    let t = s
        .admin
        .get(&format!("/audit?from={today}&to={today}&action=login"))
        .await
        .body;
    assert!(t.contains("<td>Masuk</td>"));
    let t = s.admin.get(&format!("/audit?from={tomorrow}")).await.body;
    assert!(t.contains("Tidak ada catatan yang cocok"));
    let t = s.admin.get("/audit?from=31-12-2026").await.body;
    assert!(t.contains("Tanggal tidak valid"));

    // Paging: 100 per page, then a link to older entries.
    for _ in 0..120 {
        s.admin.get(&format!("/patients/{pid}")).await;
    }
    let page = s.admin.get("/audit?action=view").await.body;
    assert_eq!(page.matches("<tr>").count(), 101, "header + 100 rows");
    let i = page.find("/audit?").unwrap();
    let href = &page[i..page[i..].find('"').unwrap() + i].replace("&amp;", "&");
    let older = s.admin.get(href).await.body;
    assert!(older.matches("<tr>").count() >= 2);
    s.db.drop().await;
}

#[tokio::test]
async fn revoke_sessions_for_one_user_or_everyone() {
    let mut s = setup().await;
    let url = s.db.owner_url();
    assert_eq!(s.asst.get("/").await.status, StatusCode::OK);
    let n = dentalicord::ops::revoke_sessions(&url, Some("sari"))
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert!(s.asst.get("/").await.redirects_to("/login"));
    assert_eq!(s.admin.get("/").await.status, StatusCode::OK);
    assert!(
        dentalicord::ops::revoke_sessions(&url, Some("nobody"))
            .await
            .is_err()
    );
    s.asst.login("sari", PW).await;
    let n = dentalicord::ops::revoke_sessions(&url, None).await.unwrap();
    assert_eq!(n, 2);
    assert!(s.admin.get("/").await.redirects_to("/login"));
    assert!(s.asst.get("/").await.redirects_to("/login"));
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'logout' AND reason = 'ops revoke-sessions'",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert_eq!(n, 3);
    s.db.drop().await;
}

/// A visit with a printed and voided sick-leave letter, and a PDF attachment.
async fn records_with_files(s: &mut Setup, pid: i64) -> (i64, String) {
    let r = s
        .admin
        .post(&format!("/patients/{pid}/visits"), &[("insurance", "UMUM")])
        .await;
    let visit: i64 = r
        .location
        .unwrap()
        .trim_start_matches("/visits/")
        .split(['/', '?'])
        .next()
        .unwrap()
        .parse()
        .unwrap();
    s.admin.get(&format!("/visits/{visit}/finish")).await;
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/sick-leave"),
            &[
                ("purpose", "work"),
                ("start_date", &today_wib().to_string()),
                ("days", "2"),
            ],
        )
        .await;
    let loc = r.location.unwrap();
    let doc: i64 = loc
        .trim_start_matches("/documents/")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    s.admin.get(&format!("/documents/{doc}/pdf")).await;
    s.admin.get(&format!("/visits/{visit}/finish")).await;
    s.admin
        .post(
            &format!("/documents/{doc}/void"),
            &[("reason", "salah tanggal")],
        )
        .await;
    assert_eq!(
        s.admin
            .get(&format!("/documents/{doc}/void.pdf"))
            .await
            .status,
        StatusCode::OK
    );
    let bytes = b"%PDF-1.4 synthetic attachment".to_vec();
    let key = s.st.files.put_original(bytes.into()).await.unwrap();
    sqlx::query(
        "INSERT INTO attachment (patient_id, visit_id, kind, storage_key, mime, size_bytes)
         VALUES ($1, $2, 'other', $3, 'application/pdf', 29)",
    )
    .bind(pid)
    .bind(visit)
    .bind(&key)
    .execute(&s.db.owner)
    .await
    .unwrap();
    (doc, key)
}

#[tokio::test]
async fn full_export_contains_tables_pdfs_attachments_and_decrypted_identifiers() {
    let mut s = setup().await;
    let (pid, p) = patient(&s, 21).await;
    let patient_no: String = sqlx::query_scalar("SELECT patient_no FROM patient WHERE id = $1")
        .bind(pid)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    records_with_files(&mut s, pid).await;

    let dir = std::env::temp_dir().join(format!("dc-export-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("export.zip");
    let mut conn = s.db.owner.acquire().await.unwrap();
    let sum = dentalicord::export::export_to_file(&mut conn, &s.st.keys, &s.st.files, &out)
        .await
        .unwrap();
    drop(conn);
    assert!(sum.tables > 30 && sum.documents == 1 && sum.attachments == 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // Never overwrites.
    let mut conn = s.db.owner.acquire().await.unwrap();
    assert!(
        dentalicord::export::export_to_file(&mut conn, &s.st.keys, &s.st.files, &out)
            .await
            .is_err()
    );
    drop(conn);

    let mut zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    let read = |zip: &mut zip::ZipArchive<std::fs::File>, name: &str| {
        let mut s = String::new();
        zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
        s
    };
    for want in [
        "README.md",
        "manifest.json",
        "data/patient.json",
        "data/patient.csv",
        "data/patient_version.json",
        "data/visit.json",
        "data/document.csv",
        "data/audit_log.json",
        "data/app_user.csv",
    ] {
        assert!(names.iter().any(|n| n == want), "missing {want}");
    }
    for skipped in [
        "data/session.json",
        "data/job.json",
        "data/_sqlx_migrations.json",
    ] {
        assert!(!names.iter().any(|n| n == skipped), "{skipped} exported");
    }
    let pdfs: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("documents/"))
        .collect();
    assert_eq!(pdfs.len(), 2, "{pdfs:?}");
    assert!(pdfs.iter().any(|n| n.ends_with("-BATAL.pdf")));
    assert!(
        names
            .iter()
            .any(|n| n.starts_with(&format!("attachments/{patient_no}/")) && n.ends_with(".pdf"))
    );

    // Identifiers decrypted; no ciphertext, blind index or credential left.
    let versions = read(&mut zip, "data/patient_version.json");
    if let Some(nik) = &p.nik {
        assert!(versions.contains(nik));
    }
    assert!(
        versions.contains(&dentalicord::patients::identity::normalize_phone(&p.phone).unwrap())
    );
    for gone in ["nik_enc", "nik_bidx", "phone_enc", "phone_bidx"] {
        assert!(!versions.contains(gone), "{gone} in export");
    }
    let users = read(&mut zip, "data/app_user.json");
    for gone in ["password_hash", "totp_secret", "recovery_codes", "$argon2"] {
        assert!(!users.contains(gone), "{gone} in export");
    }
    let csv = read(&mut zip, "data/patient.csv");
    assert!(csv.starts_with("id,patient_no,"));
    let manifest: serde_json::Value =
        serde_json::from_str(&read(&mut zip, "manifest.json")).unwrap();
    assert_eq!(manifest["rows"]["patient"], 1);

    // Audited as an export, listed on the Operations page.
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'export' AND entity_type = 'full_export'",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    assert_eq!(n, 1);
    assert!(
        s.admin
            .get("/operations")
            .await
            .body
            .contains("documents 1")
    );
    std::fs::remove_dir_all(&dir).unwrap();
    s.db.drop().await;
}

#[tokio::test]
async fn restore_check_passes_on_a_good_copy_and_names_what_is_wrong() {
    let mut s = setup().await;
    for seed in 1..=3 {
        patient(&s, seed).await;
    }
    let (pid, _) = patient(&s, 4).await;
    let (_, att_key) = records_with_files(&mut s, pid).await;
    let mut conn = s.db.owner.acquire().await.unwrap();
    let manifest = backup::manifest(&mut conn).await.unwrap();
    assert_eq!(manifest.counts["patient"], 4);
    assert!(manifest.audit_last_id.is_some());

    // The database itself stands in for a restored copy.
    let r = backup::verify_restore(&mut conn, &s.st.keys, &s.st.files, &manifest, 50)
        .await
        .unwrap();
    assert!(r.ok(), "{:?}", r.checks);
    let identifiers = r.checks.iter().find(|c| c.name == "identifiers").unwrap();
    assert!(!identifiers.detail.starts_with("0 sampled"));
    assert_eq!(r.key_fingerprints.len(), 1);

    // Rows missing compared with the manifest.
    let mut more = manifest.clone();
    *more.counts.get_mut("visit").unwrap() += 1;
    let r = backup::verify_restore(&mut conn, &s.st.keys, &s.st.files, &more, 50)
        .await
        .unwrap();
    assert_eq!(r.error_kind().as_deref(), Some("verify_row_counts"));

    // Wrong keys (e.g. a mistyped escrow copy): identifiers fail.
    let other = dentalicord::crypto::Keyring::generate();
    let r = backup::verify_restore(&mut conn, &other, &s.st.files, &manifest, 50)
        .await
        .unwrap();
    assert_eq!(r.error_kind().as_deref(), Some("verify_identifiers"));

    // Files not restored: PDFs and attachments fail.
    let empty =
        dentalicord::files::Files::new(std::sync::Arc::new(object_store::memory::InMemory::new()));
    let r = backup::verify_restore(&mut conn, &s.st.keys, &empty, &manifest, 50)
        .await
        .unwrap();
    let failed: Vec<&str> = r.checks.iter().filter(|c| !c.ok).map(|c| c.name).collect();
    assert_eq!(failed, ["pdfs", "attachments"]);

    // A damaged attachment (bytes no longer match the hash) fails.
    use object_store::ObjectStoreExt as _;
    let mem = std::sync::Arc::new(object_store::memory::InMemory::new());
    let damaged = dentalicord::files::Files::new(mem.clone());
    let docs: Vec<String> = sqlx::query_scalar("SELECT pdf_storage_key FROM document")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    for k in docs {
        let b =
            s.st.files
                .get(&k, dentalicord::files::Variant::Original)
                .await
                .unwrap();
        damaged.put_original(b).await.unwrap();
    }
    mem.put(
        &dentalicord::files::Files::path(&att_key, dentalicord::files::Variant::Original),
        object_store::PutPayload::from(b"%PDF-1.4 tampered".to_vec()),
    )
    .await
    .unwrap();
    let r = backup::verify_restore(&mut conn, &s.st.keys, &damaged, &manifest, 50)
        .await
        .unwrap();
    let failed: Vec<&str> = r.checks.iter().filter(|c| !c.ok).map(|c| c.name).collect();
    assert_eq!(failed, ["attachments"]);
    drop(conn);
    s.db.drop().await;
}

#[tokio::test]
async fn manifest_and_icons_are_public() {
    let db = TestDb::migrated().await;
    let mut c = Client::new(state(&db));
    let m = c.get("/manifest.webmanifest").await;
    assert_eq!(m.status, StatusCode::OK);
    assert_eq!(m.content_type.as_deref(), Some("application/manifest+json"));
    let v: serde_json::Value = serde_json::from_str(&m.body).unwrap();
    assert_eq!(v["display"], "standalone");
    for icon in v["icons"].as_array().unwrap() {
        let r = c.get(icon["src"].as_str().unwrap()).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.content_type.as_deref(), icon["type"].as_str());
    }
    let login = c.get("/login").await.body;
    assert!(login.contains(r#"rel="manifest""#));
    db.drop().await;
}

#[tokio::test]
async fn migrate_accepts_newer_migrations_after_a_rollback() {
    let db = TestDb::migrated().await;
    // A later release applied a migration this binary does not know.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (29991231000001, 'from a newer release', true, '\\x00', 1)",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    assert_eq!(dentalicord::ops::migrate(&db.owner_url()).await.unwrap(), 0);
    db.drop().await;
}
