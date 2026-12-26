//! M2 acceptance criterion 9: queue numbers restart each day; a skipped patient can be
//! called again and served. Also QUE-01–04 rules.
#![allow(clippy::unwrap_used)]

mod common;

use common::{Client, TestDb, add_regions, add_user, form_from, state, user};
use dentalicord::auth::{ClientInfo, Role};
use dentalicord::patients::identity::{Insurance, today_wib};
use dentalicord::queue::{self, ActOutcome, Action, AddOutcome, Channel, Status};

const PW: &str = "kopi susu di teras";

#[tokio::test]
async fn queue_numbers_restart_daily_and_skipped_can_return() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari_id = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let ayu_id = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let (sari, ayu) = (user(&db, sari_id).await, user(&db, ayu_id).await);
    let cl = ClientInfo::default();
    let people = dentalicord::dev::synth::generate(3, 0, 9).unwrap().patients;
    let mut ids = vec![];
    for p in &people {
        let i = form_from(p).validate(today_wib()).unwrap();
        let mut tx = st.db.begin().await.unwrap();
        ids.push(
            dentalicord::patients::create(&mut tx, &st.keys, &sari, &cl, &i)
                .await
                .unwrap()
                .0,
        );
        tx.commit().await.unwrap();
    }
    // A fixed day in the past: the page checks below use today, which must differ.
    let day1 = time::macros::date!(2025 - 6 - 2);
    let day2 = day1.next_day().unwrap();
    let mut tx = st.db.begin().await.unwrap();
    let mut nos = vec![];
    for (d, p) in [
        (day1, ids[0]),
        (day1, ids[1]),
        (day1, ids[2]),
        (day2, ids[1]),
        (day2, ids[0]),
    ] {
        match queue::add(&mut tx, &sari, &cl, d, p, Channel::Online, Insurance::Bpjs)
            .await
            .unwrap()
        {
            AddOutcome::Added { queue_no, .. } => nos.push(queue_no),
            o => panic!("{o:?}"),
        }
    }
    assert_eq!(nos, vec![1, 2, 3, 1, 2]);
    // Once per day while open.
    assert_eq!(
        queue::add(
            &mut tx,
            &sari,
            &cl,
            day1,
            ids[0],
            Channel::Offline,
            Insurance::Umum
        )
        .await
        .unwrap(),
        AddOutcome::AlreadyQueued
    );
    tx.commit().await.unwrap();

    let mut conn = st.db.acquire().await.unwrap();
    let list = queue::list(&mut conn, day1).await.unwrap();
    assert_eq!(
        list.iter().map(|e| e.queue_no).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(
        list.iter()
            .all(|e| e.visit_insurance == Insurance::Bpjs && e.status == Status::Waiting)
    );
    let first = list[0].id;
    drop(conn);

    let mut tx = st.db.begin().await.unwrap();
    macro_rules! act {
        ($who:expr, $a:expr) => {
            queue::act(&mut tx, $who, &ClientInfo::default(), first, $a)
                .await
                .unwrap()
        };
    }
    assert_eq!(act!(&sari, Action::Call), ActOutcome::Done(Status::Called));
    assert_eq!(act!(&sari, Action::Skip), ActOutcome::Done(Status::Skipped));
    assert_eq!(
        act!(&sari, Action::Start),
        ActOutcome::Forbidden,
        "treatment is Admin's"
    );
    assert_eq!(
        act!(&ayu, Action::Start),
        ActOutcome::WrongStatus,
        "skipped must be called first"
    );
    assert_eq!(act!(&sari, Action::Call), ActOutcome::Done(Status::Called));
    assert_eq!(
        act!(&ayu, Action::Start),
        ActOutcome::Done(Status::InTreatment)
    );
    assert_eq!(act!(&ayu, Action::Finish), ActOutcome::Done(Status::Done));
    assert_eq!(act!(&sari, Action::Cancel), ActOutcome::WrongStatus);
    tx.commit().await.unwrap();
    // Served: the patient may queue again the same day with the next number.
    let mut tx = st.db.begin().await.unwrap();
    assert!(matches!(
        queue::add(
            &mut tx,
            &sari,
            &cl,
            day1,
            ids[0],
            Channel::Offline,
            Insurance::Umum
        )
        .await
        .unwrap(),
        AddOutcome::Added { queue_no: 4, .. }
    ));
    tx.commit().await.unwrap();

    // Through the pages: today's queue, add, call.
    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    let r = c
        .post(
            "/queue",
            &[
                ("patient_id", &ids[2].to_string()),
                ("channel", "offline"),
                ("insurance", "UMUM"),
            ],
        )
        .await;
    assert!(r.redirects_to("/queue?msg=added"));
    let page = c.get("/queue").await.body;
    assert!(page.contains(&people[2].full_name));
    assert!(page.contains("Datang langsung"));
    assert_eq!(page.matches(r#" class="main""#).count(), 1);
    assert!(page.contains(r#"value="call" class="main""#));
    // Home shows the queue without a timer, which would keep the login alive for ever;
    // every page knows the idle limit for the warning.
    let home = c.get("/").await.body;
    assert!(home.contains(r#"hx-get="/queue/table" hx-trigger="load, focus from:window""#));
    assert!(home.contains(r#"data-idle="900""#) && home.contains(r#"id="idle""#));
    let id: i64 = sqlx::query_scalar("SELECT id FROM queue_entry WHERE queue_date = $1")
        .bind(today_wib())
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert!(
        c.post(&format!("/queue/{id}"), &[("action", "call")])
            .await
            .redirects_to("/queue")
    );
    // One main button in the whole list, on the patient who is next (D-100); cancelling
    // sits behind "more". For the Assistant a called patient has no main button.
    let table = c.get("/queue/table").await.body;
    assert!(table.contains("Dipanggil") && !table.contains(r#" class="main""#));
    assert!(table.contains(r#"value="cancel" class="menu-item danger""#));
    assert_eq!(
        c.post(&format!("/queue/{id}"), &[("action", "start")])
            .await
            .status,
        axum::http::StatusCode::FORBIDDEN
    );
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE entity_type = 'queue_entry'")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert!(audited >= 10);
    let _ = ayu_id;
    db.drop().await;
}
