//! M3 acceptance criteria 1–9: visit record steps 3.1–3.4, odontogram, OHI-S, ICD-10
//! diagnoses, attachments. Synthetic data only.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use common::{Client, TestDb, add_regions, add_user, admin_client, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role};
use dentalicord::patients::identity::{Insurance, today_wib};
use dentalicord::queue::{self, Action, AddOutcome, Channel};
use dentalicord::refdata::{Kind, load};
use dentalicord::web::AppState;

const PW: &str = "kopi susu di teras";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

async fn load_ref(db: &TestDb, kind: Kind, file: Option<&str>) {
    let mut tx = db.owner.begin().await.unwrap();
    let path = file.map(fixture);
    load(&mut tx, kind, path.as_deref(), "test").await.unwrap();
    tx.commit().await.unwrap();
}

struct Setup {
    db: TestDb,
    st: AppState,
    admin: Client,
    admin_id: i64,
    asst: Client,
    patients: Vec<i64>,
}

/// Reference data, an Admin (2FA), an Assistant and three synthetic patients.
async fn setup() -> Setup {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    load_ref(&db, Kind::Icd10, Some("icd10-sample.xml")).await;
    load_ref(&db, Kind::Icd9cm, Some("icd9cm-sample.txt")).await;
    load_ref(&db, Kind::Odontogram, None).await;
    let st = state(&db);
    let (admin, admin_id) = admin_client(&db, &st, "drg.ayu", PW).await;
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut asst = Client::new(st.clone());
    asst.login("sari", PW).await;
    let sari = user(&db, sari).await;
    let mut patients = vec![];
    for p in &dentalicord::dev::synth::generate(3, 0, 11)
        .unwrap()
        .patients
    {
        let i = form_from(p).validate(today_wib()).unwrap();
        let mut tx = st.db.begin().await.unwrap();
        let (id, _) =
            dentalicord::patients::create(&mut tx, &st.keys, &sari, &ClientInfo::default(), &i)
                .await
                .unwrap();
        tx.commit().await.unwrap();
        patients.push(id);
    }
    Setup {
        db,
        st,
        admin,
        admin_id,
        asst,
        patients,
    }
}

/// Queues the patient, calls them and presses "Start treatment" as Admin; returns the
/// visit id from the redirect.
async fn start_from_queue(s: &mut Setup, patient: i64) -> i64 {
    common::allergies_asked(&s.db, patient).await;
    let admin = user(&s.db, s.admin_id).await;
    let cl = ClientInfo::default();
    let mut tx = s.st.db.begin().await.unwrap();
    let AddOutcome::Added { id, .. } = queue::add(
        &mut tx,
        &admin,
        &cl,
        today_wib(),
        patient,
        Channel::Offline,
        Insurance::Bpjs,
    )
    .await
    .unwrap() else {
        panic!("not queued")
    };
    queue::act(&mut tx, &admin, &cl, id, Action::Call)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    s.admin.get("/queue").await;
    let r = s
        .admin
        .post(&format!("/queue/{id}"), &[("action", "start")])
        .await;
    let loc = r.location.unwrap();
    assert!(loc.starts_with("/visits/"), "{loc}");
    loc.trim_start_matches("/visits/")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

async fn json_post(c: &mut Client, path: &str, body: &str) -> common::Resp {
    let csrf = c.csrf.clone().unwrap();
    c.raw(
        "POST",
        path,
        &[
            ("content-type", "application/json"),
            ("x-csrf-token", &csrf),
        ],
        body.as_bytes().to_vec(),
    )
    .await
}

fn multipart(fields: &[(&str, &str)], file: Option<(&str, &str, &[u8])>) -> (String, Vec<u8>) {
    let boundary = "----dentalicordtestboundary7MA4YWxk";
    let mut b = Vec::new();
    for (k, v) in fields {
        b.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .as_bytes(),
        );
    }
    if let Some((name, mime, bytes)) = file {
        b.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        b.extend_from_slice(bytes);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), b)
}

async fn upload(
    c: &mut Client,
    path: &str,
    fields: &[(&str, &str)],
    file: Option<(&str, &str, &[u8])>,
    csrf: bool,
) -> common::Resp {
    let (ct, body) = multipart(fields, file);
    let token = c.csrf.clone().unwrap();
    let mut headers = vec![("content-type", ct.as_str())];
    if csrf {
        headers.push(("x-csrf-token", token.as_str()));
    }
    c.raw("POST", path, &headers, body).await
}

/// The odontogram data embedded in a step page.
fn odo_data(html: &str) -> serde_json::Value {
    let start = html
        .find(r#"<script type="application/json" id="odo-data">"#)
        .unwrap();
    let rest = &html[start..];
    let json = &rest[rest.find('>').unwrap() + 1..rest.find("</script>").unwrap()];
    serde_json::from_str(json).unwrap()
}

fn chart_of(v: &serde_json::Value) -> Vec<serde_json::Value> {
    v["chart"].as_array().unwrap().clone()
}

// --- Criterion 1 ---------------------------------------------------------------------------

#[tokio::test]
async fn only_admin_can_open_a_visit_and_assistant_gets_403_everywhere() {
    let mut s = setup().await;
    let p = s.patients[0];
    let visit = start_from_queue(&mut s, p).await;
    // A file to ask for.
    let png = tiny_png();
    s.admin.get(&format!("/visits/{visit}/attachments")).await;
    let r = upload(
        &mut s.admin,
        &format!("/visits/{visit}/attachments"),
        &[("kind", "intraoral_photo")],
        Some(("a.png", "image/png", &png)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let att: i64 = sqlx::query_scalar("SELECT id FROM attachment")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();

    // Every visit, file, ICD and code-editor route is declared Admin in the route table.
    let guarded = ["/visits", "/attachments", "/icd10", "/settings"];
    for def in dentalicord::web::routes() {
        if guarded.iter().any(|g| def.path.starts_with(g))
            || def.path.ends_with("/visits")
            || def.path.ends_with("/attachments")
        {
            assert_eq!(def.access, dentalicord::web::Access::Admin, "{}", def.path);
        }
    }
    // And the Assistant really gets 403 on each of them.
    s.asst.get("/queue").await;
    let gets = [
        format!("/visits/{visit}"),
        format!("/visits/{visit}/anamnesis"),
        format!("/visits/{visit}/extraoral"),
        format!("/visits/{visit}/intraoral"),
        format!("/visits/{visit}/attachments"),
        format!("/visits/{visit}/diagnoses"),
        format!("/visits/{visit}/teeth/16/history"),
        "/icd10/search?q=k02".to_owned(),
        format!("/attachments/{att}"),
        format!("/attachments/{att}/file"),
        format!("/attachments/{att}/thumb"),
        format!("/attachments/{att}/preview"),
        "/settings/codes".to_owned(),
        "/settings/logo".to_owned(),
    ];
    for path in &gets {
        assert_eq!(
            s.asst.get(path).await.status,
            StatusCode::FORBIDDEN,
            "GET {path}"
        );
    }
    let posts = [
        format!("/patients/{p}/visits"),
        format!("/visits/{visit}/anamnesis"),
        format!("/visits/{visit}/extraoral"),
        format!("/visits/{visit}/intraoral"),
        format!("/visits/{visit}/teeth/16"),
        format!("/visits/{visit}/teeth/16/reset"),
        format!("/visits/{visit}/attachments"),
        format!("/visits/{visit}/diagnoses"),
        format!("/visits/{visit}/diagnoses/1"),
        format!("/patients/{p}/attachments"),
        format!("/attachments/{att}/archive"),
        "/settings/codes/icd10/K02.1".to_owned(),
        "/settings/logo".to_owned(),
    ];
    for path in &posts {
        assert_eq!(
            s.asst.post(path, &[]).await.status,
            StatusCode::FORBIDDEN,
            "POST {path}"
        );
    }
    // Opening from the queue needs "Start treatment", which the Assistant does not have.
    let admin = user(&s.db, s.admin_id).await;
    let mut tx = s.st.db.begin().await.unwrap();
    let AddOutcome::Added { id, .. } = queue::add(
        &mut tx,
        &admin,
        &ClientInfo::default(),
        today_wib(),
        s.patients[1],
        Channel::Online,
        Insurance::Umum,
    )
    .await
    .unwrap() else {
        panic!()
    };
    queue::act(&mut tx, &admin, &ClientInfo::default(), id, Action::Call)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    s.asst.get("/queue").await;
    let r = s
        .asst
        .post(&format!("/queue/{id}"), &[("action", "start")])
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM visit")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(n, 1);
    s.db.drop().await;
}

#[tokio::test]
async fn one_draft_visit_per_patient_and_insurance_source() {
    let mut s = setup().await;
    let p = s.patients[0];
    let v1 = start_from_queue(&mut s, p).await;
    let ins: String = sqlx::query_scalar("SELECT insurance_status::text FROM visit WHERE id = $1")
        .bind(v1)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(ins, "BPJS", "insurance comes from the queue entry");
    // "Start visit" on the patient page reopens the same draft.
    s.admin.get(&format!("/patients/{p}")).await;
    let r = s
        .admin
        .post(&format!("/patients/{p}/visits"), &[("insurance", "UMUM")])
        .await;
    assert_eq!(
        r.location.as_deref(),
        Some(format!("/visits/{v1}/anamnesis?msg=reopened").as_str())
    );
    // Another patient: a new visit with the chosen insurance.
    let p2 = s.patients[1];
    let r = s
        .admin
        .post(&format!("/patients/{p2}/visits"), &[("insurance", "UMUM")])
        .await;
    assert!(r.location.unwrap().ends_with("?msg=opened"));
    s.db.drop().await;
}

// --- Criteria 2, 3, 4 and ODO-04 --------------------------------------------------------------

#[tokio::test]
async fn odontogram_notation_surfaces_and_fdi_rules() {
    let mut s = setup().await;
    let p = s.patients[0];
    let visit = start_from_queue(&mut s, p).await;
    s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    let base = format!("/visits/{visit}/teeth");

    // Criterion 2: 16 with O + cof, and rct.
    let r = json_post(
        &mut s.admin,
        &format!("{base}/16"),
        r#"{"entries":[{"surfaces":"o","code":"cof"},{"code":"rct"}]}"#,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["tooth"]["notation"], "O cof-rct");
    let page = s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    let data = odo_data(&page.body);
    let chart = chart_of(&data);
    let t16 = chart.iter().find(|t| t["tooth"] == 16).unwrap();
    assert_eq!(t16["notation"], "O cof-rct");
    assert_eq!(t16["state"]["entries"][0]["surfaces"], "O");
    // The codes carry the symbols the component draws: hatched surface, solid triangle.
    let sym = |c: &str| {
        data["codes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["code"] == c)
            .unwrap()["symbol"]
            .clone()
    };
    assert_eq!(sym("cof"), "surface-hatched");
    assert_eq!(sym("rct"), "triangle-solid-below");
    // After reload the chart is identical.
    let again = s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    assert_eq!(chart_of(&odo_data(&again.body)), chart);

    // Criterion 3: surface codes need a surface; whole-tooth codes take none.
    for code in ["car", "amf", "gif", "cof", "fis", "inl"] {
        let r = json_post(
            &mut s.admin,
            &format!("{base}/26"),
            &format!(r#"{{"entries":[{{"code":"{code}"}}]}}"#),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{code}");
        let r = json_post(
            &mut s.admin,
            &format!("{base}/26"),
            &format!(r#"{{"entries":[{{"code":"{code}","surfaces":"MO"}}]}}"#),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{code} with MO");
    }
    for code in ["mis", "rrx", "fmc", "rct", "nvt", "poc"] {
        let r = json_post(
            &mut s.admin,
            &format!("{base}/27"),
            &format!(r#"{{"entries":[{{"code":"{code}","surfaces":"O"}}]}}"#),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{code}");
    }
    // The database refuses it too.
    let rev: i64 = sqlx::query_scalar("SELECT current_revision_id FROM visit WHERE id = $1")
        .bind(visit)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    sqlx::query("INSERT INTO odontogram_tooth (revision_id, tooth_fdi) VALUES ($1, 37)")
        .bind(rev)
        .execute(&s.db.app)
        .await
        .unwrap();
    assert!(sqlx::query("INSERT INTO odontogram_entry (revision_id, tooth_fdi, seq, condition_code) VALUES ($1, 37, 1, 'car')").bind(rev).execute(&s.db.app).await.is_err());
    assert!(sqlx::query("INSERT INTO odontogram_entry (revision_id, tooth_fdi, seq, condition_code, surfaces) VALUES ($1, 37, 1, 'mis', 'O')").bind(rev).execute(&s.db.app).await.is_err());

    // Criterion 4: primary teeth 51–85; numbers outside the FDI set are refused.
    for t in [51, 55, 65, 75, 85] {
        let r = json_post(
            &mut s.admin,
            &format!("{base}/{t}"),
            r#"{"entries":[{"code":"car","surfaces":"O"}]}"#,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{t}");
    }
    for t in [10, 19, 49, 56, 86, 90, 99] {
        let r = json_post(&mut s.admin, &format!("{base}/{t}"), r#"{"entries":[]}"#).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{t}");
    }
    assert!(
        sqlx::query("INSERT INTO odontogram_tooth (revision_id, tooth_fdi) VALUES ($1, 19)")
            .bind(rev)
            .execute(&s.db.app)
            .await
            .is_err()
    );

    // Reset drops this visit's state of a tooth.
    let r = json_post(&mut s.admin, &format!("{base}/55/reset"), "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&r.body).unwrap()["tooth"],
        serde_json::Value::Null
    );

    // Each save is audited with the tooth, never the content.
    let fields: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT changed_fields FROM audit_log WHERE entity_type = 'odontogram_tooth' ORDER BY id",
    )
    .fetch_all(&s.db.owner)
    .await
    .unwrap();
    assert!(fields.iter().any(|f| f == &serde_json::json!(["tooth_16"])));

    // ODO-04: once finalized (M4 does this through the app), the chart carries over to the
    // next visit, which starts from it; the history lists the visit.
    sqlx::query("UPDATE visit_revision SET status = 'finalized', finalized_at = now(), finalized_by = $2 WHERE id = $1").bind(rev).bind(s.admin_id).execute(&s.db.owner).await.unwrap();
    // A finalized revision and its children can no longer change.
    assert!(
        sqlx::query("UPDATE visit_revision SET next_visit_plan = 'x' WHERE id = $1")
            .bind(rev)
            .execute(&s.db.app)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM odontogram_tooth WHERE revision_id = $1")
            .bind(rev)
            .execute(&s.db.app)
            .await
            .is_err()
    );
    let r = json_post(&mut s.admin, &format!("{base}/11"), r#"{"entries":[]}"#).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    s.admin.get(&format!("/patients/{p}")).await;
    let r = s
        .admin
        .post(&format!("/patients/{p}/visits"), &[("insurance", "UMUM")])
        .await;
    let loc = r.location.unwrap();
    assert!(
        loc.ends_with("?msg=opened"),
        "a finalized visit is not reopened: {loc}"
    );
    let v2: i64 = loc
        .trim_start_matches("/visits/")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let page = s.admin.get(&format!("/visits/{v2}/intraoral")).await;
    let chart2 = chart_of(&odo_data(&page.body));
    let t16 = chart2.iter().find(|t| t["tooth"] == 16).unwrap();
    assert_eq!(
        (t16["notation"].as_str(), t16["source"].as_str()),
        (Some("O cof-rct"), Some("earlier"))
    );
    let h = s.admin.get(&format!("/visits/{v2}/teeth/16/history")).await;
    let hist: Vec<serde_json::Value> = serde_json::from_str(&h.body).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0]["notation"], "O cof-rct");
    // Charting 16 again in the new visit stores only that tooth there.
    s.admin.get(&format!("/visits/{v2}/intraoral")).await;
    let r = json_post(
        &mut s.admin,
        &format!("/visits/{v2}/teeth/16"),
        r#"{"entries":[{"code":"mis"}]}"#,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM odontogram_tooth t JOIN visit v ON v.current_revision_id = t.revision_id WHERE v.id = $1").bind(v2).fetch_one(&s.db.owner).await.unwrap();
    assert_eq!(n, 1);
    s.db.drop().await;
}

// --- Steps 3.1, 3.2.1 and criterion 6 ------------------------------------------------------

#[tokio::test]
async fn steps_save_and_ohis_computes() {
    let mut s = setup().await;
    let p0 = s.patients[0];
    let visit = start_from_queue(&mut s, p0).await;

    s.admin.get(&format!("/visits/{visit}/anamnesis")).await;
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/anamnesis"),
            &[
                ("complaint", "Sakit gigi belakang"),
                ("since_when", "3 hari"),
                ("complaint_status", "new"),
                ("teeth", "36 16"),
                ("allergy_confirmed", "on"),
            ],
        )
        .await;
    assert_eq!(
        r.location.as_deref(),
        Some(format!("/visits/{visit}/anamnesis?msg=saved").as_str())
    );
    let page = s.admin.get(&format!("/visits/{visit}/anamnesis")).await;
    assert!(page.body.contains(r#"value="16 36""#), "teeth sorted");
    assert!(page.body.contains("Sakit gigi belakang"));
    let r = s
        .admin
        .post(&format!("/visits/{visit}/anamnesis"), &[("teeth", "19")])
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    s.admin.get(&format!("/visits/{visit}/extraoral")).await;
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/extraoral"),
            &[("facial_asymmetry", "Tidak ada"), ("temperature", "Normal")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"));

    // Criterion 6: all six teeth: DI 1.00, CI 0.00, OHI-S 1.00, good.
    s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    let stems = ["16b", "11la", "26b", "36l", "31la", "46l"];
    let mut f: Vec<(String, String)> = vec![];
    for st in stems {
        f.push((format!("debris_{st}"), "1".into()));
        f.push((format!("calculus_{st}"), "0".into()));
    }
    let fr: Vec<(&str, &str)> = f.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let r = s
        .admin
        .post(&format!("/visits/{visit}/intraoral"), &fr)
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"));
    let page = s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    let result = &page.body[page.body.find("ohis-result").unwrap()..];
    for want in [
        r#""di">1,00</dd>"#,
        r#""ci">0,00</dd>"#,
        r#""cat">Baik</dd>"#,
        r#""n">6</dd>"#,
    ] {
        assert!(result.contains(want), "{want}");
    }
    let row: (String, String, String, String) =
        sqlx::query_as("SELECT di::text, ci::text, ohis::text, category::text FROM ohis_score")
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(
        row,
        ("1.00".into(), "0.00".into(), "1.00".into(), "good".into())
    );

    // One tooth unscored: divisor 5. Debris 1×5, calculus 1,0,0,0,0 → 1.00 + 0.20 = 1.20.
    let mut f: Vec<(String, String)> = vec![];
    for (i, st) in stems.iter().take(5).enumerate() {
        f.push((format!("debris_{st}"), "1".into()));
        f.push((
            format!("calculus_{st}"),
            if i == 0 { "1" } else { "0" }.into(),
        ));
    }
    let fr: Vec<(&str, &str)> = f.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    s.admin
        .post(&format!("/visits/{visit}/intraoral"), &fr)
        .await;
    let row: (String, String, String, String) =
        sqlx::query_as("SELECT di::text, ci::text, ohis::text, category::text FROM ohis_score")
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(
        row,
        ("1.00".into(), "0.20".into(), "1.20".into(), "good".into())
    );
    let page = s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    assert!(page.body[page.body.find("ohis-result").unwrap()..].contains(r#""n">5</dd>"#));
    // A tooth with only one of the two scores is refused.
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/intraoral"),
            &[("debris_16b", "2")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Saves are audited with field names only.
    let fields: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT changed_fields FROM audit_log WHERE entity_type = 'anamnesis'")
            .fetch_all(&s.db.owner)
            .await
            .unwrap();
    assert!(fields[0].to_string().contains("complaint"));
    assert!(!fields[0].to_string().contains("Sakit"));
    s.db.drop().await;
}

#[tokio::test]
async fn save_and_next_filled_tabs_and_next_link() {
    let mut s = setup().await;
    let p0 = s.patients[0];
    let visit = start_from_queue(&mut s, p0).await;

    // Nothing recorded yet: no tab is marked; form steps offer "save and next", no link.
    let page = s.admin.get(&format!("/visits/{visit}/anamnesis")).await;
    assert!(!page.body.contains("step-filled"));
    assert!(page.body.contains(r#"name="next" value="1""#));
    assert!(page.body.contains("Simpan, lanjut ke 3.2.1 Ekstra-oral"));
    // The OHI-S box is there for live scoring, hidden until a tooth is scored.
    let page = s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    assert!(page.body.contains(r#"data-ohis data-good="Baik""#));
    assert!(page.body.contains(r#"<dl class="ohis-result" hidden>"#));

    // "Save and next" saves and moves on; a plain save stays on the step.
    s.admin.get(&format!("/visits/{visit}/anamnesis")).await;
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/anamnesis"),
            &[("complaint", "Gusi berdarah"), ("next", "1")],
        )
        .await;
    assert_eq!(
        r.location.as_deref(),
        Some(format!("/visits/{visit}/extraoral?msg=saved").as_str())
    );
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/extraoral"),
            &[("temperature", "36,8"), ("next", "1")],
        )
        .await;
    assert_eq!(
        r.location.as_deref(),
        Some(format!("/visits/{visit}/intraoral?msg=saved").as_str())
    );
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/intraoral"),
            &[("gingiva", "Merah")],
        )
        .await;
    assert_eq!(
        r.location.as_deref(),
        Some(format!("/visits/{visit}/intraoral?msg=saved").as_str())
    );
    // An invalid save with "next" stays on the step with the error.
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/intraoral"),
            &[("debris_16b", "2"), ("next", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // The three saved steps are marked, the others not; list steps link to the next.
    let page = s.admin.get(&format!("/visits/{visit}/diagnoses")).await;
    let tabs = &page.body[page.body.find(r#"class="rail""#).unwrap()..];
    let tabs = &tabs[..tabs.find("</nav>").unwrap()];
    assert_eq!(tabs.matches("step-filled").count(), 3, "{tabs}");
    for step in ["anamnesis", "extraoral", "intraoral"] {
        let a = &tabs[tabs.find(&format!("/{step}\"")).unwrap()..];
        assert!(
            a[..a.find("</a>").unwrap()].contains("sudah diisi"),
            "{step}"
        );
    }
    assert!(page.body.contains(&format!(
        r#"href="/visits/{visit}/consent">Lanjut ke 3.5 Persetujuan tindakan"#
    )));
    assert!(!page.body.contains(r#"name="next" value="1""#));
    // The flash message is in the bottom bar, always in view.
    let page = s
        .admin
        .get(&format!("/visits/{visit}/intraoral?msg=saved"))
        .await;
    let nav = page.body.find("</nav>").unwrap();
    let flash = page.body.find("data-flash").unwrap();
    assert!(flash > nav);
    // Dates on screen read as on paper: dd-mm-yyyy.
    let d = today_wib();
    let dmy = format!("{:02}-{:02}-{}", d.day(), u8::from(d.month()), d.year());
    assert!(page.body.contains(&dmy), "{dmy}");
    s.db.drop().await;
}

#[tokio::test]
async fn extraoral_normal_fill_and_temperature_in_celsius() {
    let mut s = setup().await;
    let p0 = s.patients[0];
    let visit = start_from_queue(&mut s, p0).await;
    let page = s.admin.get(&format!("/visits/{visit}/extraoral")).await;
    assert!(page.body.contains("data-fill-normal"));
    assert!(page.body.contains(r#"data-normal="Simetris""#));
    assert!(page.body.contains(r#"data-normal="Tidak teraba""#));
    assert!(page.body.contains("°C"));
    // A bare number gets the unit; text stays as typed; out of range is refused.
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/extraoral"),
            &[("temperature", "36,8"), ("skin_colour", "Normal")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"));
    let t: String = sqlx::query_scalar("SELECT temperature FROM extraoral_exam")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(t, "36,8 °C");
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/extraoral"),
            &[("temperature", "60")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r.body.contains("Suhu harus antara 30 dan 45 °C."));
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/extraoral"),
            &[("temperature", "afebris")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=saved"));
    s.db.drop().await;
}

#[tokio::test]
async fn complaint_teeth_and_charted_findings_lead_to_the_diagnosis() {
    let mut s = setup().await;
    let p0 = s.patients[0];
    let visit = start_from_queue(&mut s, p0).await;
    s.admin.get(&format!("/visits/{visit}/anamnesis")).await;
    s.admin
        .post(
            &format!("/visits/{visit}/anamnesis"),
            &[("complaint", "Ngilu"), ("teeth", "36")],
        )
        .await;
    // The intra-oral chart marks the complaint tooth (the diagnosis picker does not).
    let page = s.admin.get(&format!("/visits/{visit}/intraoral")).await;
    assert_eq!(odo_data(&page.body)["complaint"], serde_json::json!([36]));
    assert!(page.body.contains(r#""odo-complaint":"Gigi keluhan""#));
    let r = json_post(
        &mut s.admin,
        &format!("/visits/{visit}/teeth/36"),
        r#"{"has_calculus":true,"entries":[{"surfaces":"O","code":"car"}]}"#,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // The first diagnosis starts from the complaint teeth; findings link to a search.
    let page = s.admin.get(&format!("/visits/{visit}/diagnoses")).await;
    assert_eq!(odo_data(&page.body)["complaint"], serde_json::json!([]));
    assert!(
        page.body
            .contains(r#"id="dx_teeth" name="teeth" value="36""#)
    );
    assert!(page.body.contains("Diisi dari gigi keluhan (3.1)"));
    let caries = format!(r#"href="/visits/{visit}/diagnoses?q=K02&#38;teeth=36#dx-add""#);
    assert!(page.body.contains(&caries), "{}", page.body);
    assert!(page.body.contains("pada gigi 36: cari K02<"));
    assert!(page.body.contains("Kalkulus pada gigi 36: cari K03.6"));
    // The empty search folds the whole shortlist instead of an inner scroll box.
    assert!(page.body.contains(r#"<details class="icd-shortlist">"#));

    let page = s
        .admin
        .get(&format!("/visits/{visit}/diagnoses?q=K02&teeth=36"))
        .await;
    assert!(page.body.contains(r#"name="q" value="K02""#));
    assert!(page.body.contains(r#"value="K02.1""#));
    assert!(!page.body.contains("icd-shortlist"));
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/diagnoses"),
            &[("code", "K02.1"), ("teeth", "36")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=dx_added"));
    // Later diagnoses start empty: they may concern the whole mouth.
    let page = s.admin.get(&format!("/visits/{visit}/diagnoses")).await;
    assert!(page.body.contains(r#"id="dx_teeth" name="teeth" value="""#));
    assert!(!page.body.contains("Diisi dari gigi keluhan"));
    s.db.drop().await;
}

#[tokio::test]
async fn last_scaling_date_prefills_from_the_previous_finalized_visit() {
    let mut s = setup().await;
    let p = s.patients[0];
    let v1 = start_from_queue(&mut s, p).await;
    s.admin.get(&format!("/visits/{v1}/intraoral")).await;
    s.admin
        .post(
            &format!("/visits/{v1}/intraoral"),
            &[("last_scaling_date", "2026-06-01")],
        )
        .await;
    sqlx::query("UPDATE visit_revision r SET status = 'finalized', finalized_at = now(), finalized_by = $2 FROM visit v WHERE v.current_revision_id = r.id AND v.id = $1").bind(v1).bind(s.admin_id).execute(&s.db.owner).await.unwrap();
    s.admin.get(&format!("/patients/{p}")).await;
    let r = s
        .admin
        .post(&format!("/patients/{p}/visits"), &[("insurance", "UMUM")])
        .await;
    let v2: i64 = r
        .location
        .unwrap()
        .trim_start_matches("/visits/")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let page = s.admin.get(&format!("/visits/{v2}/intraoral")).await;
    assert!(page.body.contains(r#"value="2026-06-01""#));
    // A future date is refused.
    let r = s
        .admin
        .post(
            &format!("/visits/{v2}/intraoral"),
            &[("last_scaling_date", "2999-01-01")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    s.db.drop().await;
}

// --- Criterion 7 --------------------------------------------------------------------------

#[tokio::test]
async fn icd10_search_shortlist_first_labels_and_multi_tooth_diagnosis() {
    let mut s = setup().await;
    // An Admin's own label is never overwritten by the labels file.
    sqlx::query("UPDATE icd10_code SET label_id = 'Label milik Admin' WHERE code = 'K02.9'")
        .execute(&s.db.owner)
        .await
        .unwrap();
    load_ref(&s.db, Kind::IcdLabels, Some("icd-labels-sample.csv")).await;
    let labels: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT code, label_id FROM icd10_code WHERE code IN ('K02.1', 'K02.9') ORDER BY code",
    )
    .fetch_all(&s.db.owner)
    .await
    .unwrap();
    assert_eq!(labels[0].1.as_deref(), Some("Karies dentin"));
    assert_eq!(labels[1].1.as_deref(), Some("Label milik Admin"));
    let l9: Option<String> =
        sqlx::query_scalar("SELECT label_id FROM icd9cm_code WHERE code = '23.01'")
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(l9.as_deref(), Some("Pencabutan gigi sulung"));

    let p0 = s.patients[0];
    let visit = start_from_queue(&mut s, p0).await;
    // Empty query: the dental shortlist, Indonesian labels, categories as headings.
    let r = s.admin.get("/icd10/search?q=").await;
    assert!(r.body.contains("Karies dentin"));
    assert!(
        r.body
            .contains(r#"<li class="heading shortlist"><strong>K02</strong>"#),
        "{}",
        r.body
    );
    assert!(r.body.contains(r#"value="K02.1""#));
    assert!(
        !r.body.contains(r#"value="K02""#),
        "categories cannot be chosen"
    );
    assert!(!r.body.contains("J06.9"));
    // Shortlist first: on a word query, dental codes come before others.
    // Every fixture title has "test title": J06.9 sorts before K02.1 by code, but the
    // shortlist comes first.
    let r = s.admin.get("/icd10/search?q=test%20title").await;
    let (k, j) = (
        r.body.find(r#"value="K02.1""#).unwrap(),
        r.body.find(r#"value="J06.9""#).unwrap(),
    );
    assert!(k < j, "shortlist first");
    // A non-dental code is found too.
    let r = s.admin.get("/icd10/search?q=j069").await;
    assert!(r.body.contains(r#"value="J06.9""#), "{}", r.body);
    let r = s.admin.get("/icd10/search?q=karies%20dentin").await;
    assert!(r.body.contains(r#"value="K02.1""#));
    // English UI: the official title.
    s.admin.get("/account").await;
    s.admin.post("/account/locale", &[("locale", "en")]).await;
    let r = s.admin.get("/icd10/search?q=K02.1").await;
    assert!(!r.body.contains("Karies dentin"));

    // A diagnosis linked to several teeth, with surfaces.
    s.admin.get(&format!("/visits/{visit}/diagnoses")).await;
    let r = s
        .admin
        .post(
            &format!("/visits/{visit}/diagnoses"),
            &[("code", "K02.1"), ("teeth", "26 16:om")],
        )
        .await;
    assert!(r.location.unwrap().ends_with("msg=dx_added"));
    let page = s.admin.get(&format!("/visits/{visit}/diagnoses")).await;
    assert!(page.body.contains("16 MO, 26"), "{}", page.body);
    let teeth: Vec<(i16, Option<String>)> = sqlx::query_as(
        "SELECT tooth_fdi, surfaces::text FROM visit_diagnosis_tooth ORDER BY tooth_fdi",
    )
    .fetch_all(&s.db.owner)
    .await
    .unwrap();
    assert_eq!(teeth, vec![(16, Some("MO".into())), (26, None)]);
    // The first diagnosis is primary; a category is refused; a non-dental code is fine.
    let r = s
        .admin
        .post(&format!("/visits/{visit}/diagnoses"), &[("code", "K02")])
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    s.admin
        .post(&format!("/visits/{visit}/diagnoses"), &[("code", "J06.9")])
        .await;
    let prim: Vec<(String, bool)> =
        sqlx::query_as("SELECT icd10_code, is_primary FROM visit_diagnosis ORDER BY seq")
            .fetch_all(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(prim, vec![("K02.1".into(), true), ("J06.9".into(), false)]);
    // Removing the primary promotes the next one.
    let first: i64 =
        sqlx::query_scalar("SELECT id FROM visit_diagnosis WHERE icd10_code = 'K02.1'")
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    s.admin.get(&format!("/visits/{visit}/diagnoses")).await;
    s.admin
        .post(
            &format!("/visits/{visit}/diagnoses/{first}"),
            &[("action", "remove")],
        )
        .await;
    let prim: Vec<(String, bool)> =
        sqlx::query_as("SELECT icd10_code, is_primary FROM visit_diagnosis ORDER BY seq")
            .fetch_all(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(prim, vec![("J06.9".into(), true)]);

    // Admin edits a label in Settings; audited by code.
    s.admin.get("/settings/codes?set=icd10&q=K02.1").await;
    let r = s
        .admin
        .post(
            "/settings/codes/icd10/K02.1",
            &[("label_id", "Karies dentin (ubah)"), ("shortlist", "on")],
        )
        .await;
    assert!(r.location.unwrap().contains("msg=saved"));
    let reason: Option<String> =
        sqlx::query_scalar("SELECT reason FROM audit_log WHERE entity_type = 'icd10_code'")
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(reason.as_deref(), Some("K02.1"));
    s.db.drop().await;
}

// --- Criterion 8 --------------------------------------------------------------------------

fn tiny_png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(40, 30, image::Rgb([200, 120, 40]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A JPEG of at least 5 MB: noise does not compress.
fn big_jpeg() -> Vec<u8> {
    let (w, h) = (2400u32, 1800u32);
    let mut state = 0x1234_5678u32;
    let img = image::RgbImage::from_fn(w, h, |_, _| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let [a, b, c, _] = state.to_le_bytes();
        image::Rgb([a, b, c])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
        .encode_image(&img)
        .unwrap();
    out
}

fn sha256(b: &[u8]) -> String {
    dentalicord::files::sha256_hex(b)
}

#[tokio::test]
async fn uploads_thumbnail_type_check_and_unchanged_original() {
    let mut s = setup().await;
    let p = s.patients[0];
    let visit = start_from_queue(&mut s, p).await;
    let jpg = big_jpeg();
    assert!(jpg.len() >= 5 * 1024 * 1024, "{} bytes", jpg.len());
    let path = format!("/visits/{visit}/attachments");
    s.admin.get(&path).await;

    let r = upload(
        &mut s.admin,
        &path,
        &[
            ("kind", "xray_panoramic"),
            ("taken_at", "2026-12-01"),
            ("caption", "Panoramik"),
        ],
        Some(("rontgen.jpg", "image/jpeg", &jpg)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id: i64 = sqlx::query_scalar("SELECT id FROM attachment")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert!(
        r.body
            .contains(&format!(r#"src="/attachments/{id}/thumb""#)),
        "{}",
        r.body
    );
    let thumb = s.admin.get(&format!("/attachments/{id}/thumb")).await;
    assert_eq!(thumb.status, StatusCode::OK);
    assert_eq!(thumb.content_type.as_deref(), Some("image/jpeg"));
    let t = image::load_from_memory(&thumb.bytes).unwrap();
    assert!(t.width() <= 320 && t.height() <= 320);

    // The original is stored as uploaded and unchanged after viewing.
    let key: String = sqlx::query_scalar("SELECT storage_key FROM attachment WHERE id = $1")
        .bind(id)
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(key, sha256(&jpg));
    let viewer = s.admin.get(&format!("/attachments/{id}")).await;
    assert_eq!(viewer.status, StatusCode::OK);
    s.admin.get(&format!("/attachments/{id}/preview")).await;
    let orig = s.admin.get(&format!("/attachments/{id}/file")).await;
    assert_eq!(sha256(&orig.bytes), key);
    let stored =
        s.st.files
            .get(&key, dentalicord::files::Variant::Original)
            .await
            .unwrap();
    assert_eq!(sha256(&stored), key);
    // The file name from the browser is not kept anywhere.
    let dump: String = sqlx::query_scalar("SELECT row_to_json(a)::text FROM attachment a")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert!(!dump.contains("rontgen"));
    let views: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'view' AND entity_type = 'attachment' AND patient_id = $1").bind(p).fetch_one(&s.db.owner).await.unwrap();
    assert_eq!(views, 2, "viewer and original are audited");

    // A .exe renamed .jpg is refused, and nothing is stored.
    let mut exe = b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff\x00\x00".to_vec();
    exe.extend(std::iter::repeat_n(0u8, 4000));
    let r = upload(
        &mut s.admin,
        &path,
        &[("kind", "other")],
        Some(("foto.jpg", "image/jpeg", &exe)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r.body.contains("Hanya JPG, PNG, atau PDF"), "{}", r.body);
    // A fake JPEG header with junk after it is refused as unreadable.
    let mut fake = vec![0xFF, 0xD8, 0xFF, 0xE0];
    fake.extend(std::iter::repeat_n(7u8, 2000));
    let r = upload(
        &mut s.admin,
        &path,
        &[("kind", "other")],
        Some(("x.jpg", "image/jpeg", &fake)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Without the CSRF header the upload is refused before reading the body.
    let r = upload(
        &mut s.admin,
        &path,
        &[("kind", "other")],
        Some(("a.png", "image/png", &tiny_png())),
        false,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM attachment")
        .fetch_one(&s.db.owner)
        .await
        .unwrap();
    assert_eq!(n, 1);

    // A PDF is kept and shown as an icon (no thumbnail).
    let pdf = b"%PDF-1.4\n1 0 obj << >> endobj\ntrailer << >>\n%%EOF\n".to_vec();
    let r = upload(
        &mut s.admin,
        &format!("/patients/{p}/attachments"),
        &[("kind", "lab_result")],
        Some(("lab.pdf", "application/pdf", &pdf)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("file-icon"));
    let pdf_id: i64 =
        sqlx::query_scalar("SELECT id FROM attachment WHERE mime = 'application/pdf'")
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert_eq!(
        s.admin
            .get(&format!("/attachments/{pdf_id}/thumb"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let f = s.admin.get(&format!("/attachments/{pdf_id}/file")).await;
    assert_eq!(f.bytes, pdf);
    assert_eq!(f.content_type.as_deref(), Some("application/pdf"));

    // Archive needs a reason; restore brings it back; nothing is deleted.
    s.admin.get(&format!("/attachments/{id}")).await;
    let r = s
        .admin
        .post(&format!("/attachments/{id}/archive"), &[("reason", "")])
        .await;
    assert!(r.location.unwrap().ends_with("msg=reason"));
    s.admin
        .post(
            &format!("/attachments/{id}/archive"),
            &[("reason", "Salah pasien")],
        )
        .await;
    let archived: bool =
        sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM attachment WHERE id = $1")
            .bind(id)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert!(archived);
    s.admin
        .post(&format!("/attachments/{id}/restore"), &[])
        .await;
    let archived: bool =
        sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM attachment WHERE id = $1")
            .bind(id)
            .fetch_one(&s.db.owner)
            .await
            .unwrap();
    assert!(!archived);
    assert!(
        sqlx::query("DELETE FROM attachment")
            .execute(&s.db.app)
            .await
            .is_err()
    );
    s.db.drop().await;
}

#[tokio::test]
async fn orphan_sweep_keeps_referenced_files() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let files = dentalicord::files::Files::local(dir.path()).unwrap();
    let kept = files
        .put_original(bytes::Bytes::from(tiny_png()))
        .await
        .unwrap();
    let orphan = files
        .put_original(bytes::Bytes::from_static(b"%PDF-1.4 orphan"))
        .await
        .unwrap();
    sqlx::query("UPDATE practice_settings SET logo_storage_key = $1, logo_mime = 'image/png'")
        .bind(&kept)
        .execute(&s.db.owner)
        .await
        .unwrap();
    // Files younger than the minimum age are left alone.
    assert_eq!(
        files
            .sweep_orphans(&s.db.app, time::Duration::days(1))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        files
            .sweep_orphans(&s.db.app, time::Duration::ZERO)
            .await
            .unwrap(),
        1
    );
    assert!(
        files
            .get(&kept, dentalicord::files::Variant::Original)
            .await
            .is_ok()
    );
    assert!(
        files
            .get(&orphan, dentalicord::files::Variant::Original)
            .await
            .is_err()
    );
    s.db.drop().await;
}

#[tokio::test]
async fn clinic_logo_upload() {
    let mut s = setup().await;
    s.admin.get("/settings").await;
    let png = tiny_png();
    let r = upload(
        &mut s.admin,
        "/settings/logo",
        &[],
        Some(("logo.png", "image/png", &png)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("/settings/logo?v="));
    let got = s.admin.get("/settings/logo").await;
    assert_eq!(got.bytes, png);
    let pdf = b"%PDF-1.4\n%%EOF\n".to_vec();
    let r = upload(
        &mut s.admin,
        "/settings/logo",
        &[],
        Some(("logo.pdf", "application/pdf", &pdf)),
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    s.db.drop().await;
}

// --- Criterion 9 --------------------------------------------------------------------------

#[tokio::test]
async fn viewing_a_visit_is_audited_with_the_patient() {
    let mut s = setup().await;
    let p = s.patients[0];
    let visit = start_from_queue(&mut s, p).await;
    let before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'view' AND entity_type = 'visit'",
    )
    .fetch_one(&s.db.owner)
    .await
    .unwrap();
    for step in [
        "anamnesis",
        "extraoral",
        "intraoral",
        "attachments",
        "diagnoses",
    ] {
        assert_eq!(
            s.admin.get(&format!("/visits/{visit}/{step}")).await.status,
            StatusCode::OK,
            "{step}"
        );
    }
    let rows: Vec<(Option<i64>, Option<i64>, Option<i64>)> = sqlx::query_as("SELECT patient_id, entity_id, user_id FROM audit_log WHERE action = 'view' AND entity_type = 'visit' ORDER BY id").fetch_all(&s.db.owner).await.unwrap();
    assert_eq!(rows.len() as i64 - before, 5);
    for r in &rows {
        assert_eq!(*r, (Some(p), Some(visit), Some(s.admin_id)));
    }
    let created: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'create' AND entity_type = 'visit' AND patient_id = $1").bind(p).fetch_one(&s.db.owner).await.unwrap();
    assert_eq!(created, 1);
    s.db.drop().await;
}

/// D-100: the patient page offers one main action, continuing the open draft when there
/// is one; the visit step has its save buttons in the bottom bar and guards unsaved work.
#[tokio::test]
async fn patient_page_leads_with_the_draft_and_the_step_guards_unsaved_work() {
    let mut s = setup().await;
    let p = s.patients[0];
    let page = s.admin.get(&format!("/patients/{p}")).await.body;
    assert!(page.contains(r#"<summary class="button">Mulai kunjungan</summary>"#));
    assert!(!page.contains("Lanjutkan kunjungan"));

    let visit = start_from_queue(&mut s, p).await;
    let page = s.admin.get(&format!("/patients/{p}")).await.body;
    assert!(page.contains(&format!(
        r#"<a class="button" href="/visits/{visit}">Lanjutkan kunjungan</a>"#
    )));
    assert!(page.contains(r#"<summary class="button secondary small">Kunjungan baru</summary>"#));
    // The Assistant sees the identity and the queue, nothing of the visits (QUE-04).
    let page = s.asst.get(&format!("/patients/{p}")).await.body;
    assert!(page.contains(r#"<summary class="button">Masukkan antrean</summary>"#));
    assert!(!page.contains("/visits") && !page.contains("Lanjutkan kunjungan"));

    let page = s
        .admin
        .get(&format!("/visits/{visit}/intraoral"))
        .await
        .body;
    for want in [
        r#"id="step-form" data-guard"#,
        r#"<button type="submit" form="step-form" name="next" value="1""#,
        r#"id="unsaved""#,
        r#"<input type="radio" name="debris_16b" value="3">"#,
        r#"<input type="radio" name="calculus_46l" value="" checked>"#,
    ] {
        assert!(page.contains(want), "{want}");
    }
    // Finalized: no save button, a plain way forward and the reason.
    let r = s
        .admin
        .post(&format!("/visits/{visit}/finalize"), &[])
        .await;
    assert!(r.location.unwrap().ends_with("msg=locked"));
    let page = s
        .admin
        .get(&format!("/visits/{visit}/intraoral"))
        .await
        .body;
    assert!(!page.contains(r#"form="step-form""#));
    assert!(page.contains("Kunjungan ini sudah final dan tidak bisa diubah."));
    assert!(page.contains("Lanjut ke 3.3 Pemeriksaan penunjang"));
    let page = s.admin.get(&format!("/patients/{p}")).await.body;
    assert!(page.contains(r#"<summary class="button">Mulai kunjungan</summary>"#));
    s.db.drop().await;
}
