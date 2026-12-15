//! M1 criterion 9: retries with backoff, dead after the limit, no job runs twice;
//! scheduler and outbox basics.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::TestDb;
use dentalicord::jobs::{
    self, Every, JobError, MAX_ATTEMPTS, Ran, Schedule, Worker, backoff, schedule_tick,
};
use dentalicord::outbox::{self, OutboxEvent};
use time::{Duration, OffsetDateTime};

async fn enqueue(db: &TestDb, kind: &str) -> i64 {
    let mut conn = db.app.acquire().await.unwrap();
    jobs::enqueue(&mut conn, kind, serde_json::json!({"id": 1}), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn failing_job_backs_off_then_dies() {
    let db = TestDb::migrated().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let worker = Worker::new(db.app.clone()).handle("flaky", move |_| {
        c.fetch_add(1, Ordering::SeqCst);
        async { Err(JobError { kind: "upstream" }) }
    });
    let id = enqueue(&db, "flaky").await;

    for attempt in 1..=MAX_ATTEMPTS {
        let before = OffsetDateTime::now_utc();
        let ran = worker.run_once().await.unwrap();
        let (status, run_at, attempts, kind): (String, OffsetDateTime, i32, Option<String>) =
            sqlx::query_as(
                "SELECT status::text, run_at, attempts, last_error_kind FROM job WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&db.app)
            .await
            .unwrap();
        assert_eq!(attempts, attempt);
        assert_eq!(kind.as_deref(), Some("upstream"));
        if attempt < MAX_ATTEMPTS {
            assert_eq!(ran, Some((id, Ran::Retry)));
            assert_eq!(status, "pending");
            let wait = run_at - before;
            let expected = backoff(attempt);
            assert!(
                wait >= expected - Duration::seconds(1) && wait <= expected + Duration::seconds(2),
                "attempt {attempt}: waited {wait}, expected {expected}"
            );
            // Not due yet: nothing runs.
            assert_eq!(worker.run_once().await.unwrap(), None);
            // Fast-forward to the retry time.
            sqlx::query("UPDATE job SET run_at = now() WHERE id = $1")
                .bind(id)
                .execute(&db.app)
                .await
                .unwrap();
        } else {
            assert_eq!(ran, Some((id, Ran::Dead)));
            assert_eq!(status, "dead");
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    // Dead jobs are never picked up again.
    sqlx::query("UPDATE job SET run_at = now() WHERE id = $1")
        .bind(id)
        .execute(&db.app)
        .await
        .unwrap();
    assert_eq!(worker.run_once().await.unwrap(), None);
    db.drop().await;
}

#[tokio::test]
async fn two_workers_never_run_the_same_job() {
    let db = TestDb::migrated().await;
    sqlx::raw_sql(
        "CREATE TABLE job_run (job_id bigint NOT NULL); GRANT INSERT, SELECT ON job_run TO dentalicord_app;",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    let n = 60;
    for _ in 0..n {
        enqueue(&db, "count").await;
    }
    let worker = Worker::new(db.app.clone()).handle("count", |ctx| async move {
        // Widen the race window between claiming and finishing.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        sqlx::query("INSERT INTO job_run VALUES ($1)")
            .bind(ctx.id)
            .execute(&ctx.db)
            .await?;
        Ok(())
    });
    let mut tasks = vec![];
    for _ in 0..2 {
        let w = worker.clone();
        tasks.push(tokio::spawn(async move {
            let mut ran = 0;
            while w.run_once().await.unwrap().is_some() {
                ran += 1;
            }
            ran
        }));
    }
    let mut per_worker = vec![];
    for t in tasks {
        per_worker.push(t.await.unwrap());
    }
    assert_eq!(per_worker.iter().sum::<i32>(), n);
    assert!(
        per_worker.iter().all(|r| *r > 0),
        "one worker did everything: {per_worker:?}"
    );
    let (runs, distinct): (i64, i64) =
        sqlx::query_as("SELECT count(*), count(DISTINCT job_id) FROM job_run")
            .fetch_one(&db.app)
            .await
            .unwrap();
    assert_eq!((runs, distinct), (i64::from(n), i64::from(n)));
    let done: i64 = sqlx::query_scalar("SELECT count(*) FROM job WHERE status = 'done'")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(done, i64::from(n));
    db.drop().await;
}

#[tokio::test]
async fn job_of_a_crashed_worker_is_claimed_after_its_lease() {
    let db = TestDb::migrated().await;
    let id = enqueue(&db, "noop").await;
    // A worker claimed it and died: running, lease still valid.
    sqlx::query(
        "UPDATE job SET status = 'running', attempts = 1, locked_until = now() + interval '5 minutes' WHERE id = $1",
    )
    .bind(id)
    .execute(&db.app)
    .await
    .unwrap();
    let worker = Worker::new(db.app.clone()).handle("noop", |_| async { Ok(()) });
    assert_eq!(worker.run_once().await.unwrap(), None);
    sqlx::query("UPDATE job SET locked_until = now() - interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(&db.app)
        .await
        .unwrap();
    assert_eq!(worker.run_once().await.unwrap(), Some((id, Ran::Done)));
    db.drop().await;
}

#[tokio::test]
async fn unknown_kind_fails_instead_of_vanishing() {
    let db = TestDb::migrated().await;
    let id = enqueue(&db, "nobody_handles_this").await;
    let worker = Worker::new(db.app.clone());
    assert_eq!(worker.run_once().await.unwrap(), Some((id, Ran::Retry)));
    db.drop().await;
}

#[tokio::test]
async fn scheduler_queues_each_occurrence_once() {
    let db = TestDb::migrated().await;
    let s = [Schedule {
        kind: "tick",
        every: Every::Interval(Duration::hours(1)),
    }];
    let t = time::macros::datetime!(2026-12-14 10:20 UTC);
    assert_eq!(schedule_tick(&db.app, &s, t).await.unwrap(), 1);
    assert_eq!(
        schedule_tick(&db.app, &s, t + Duration::minutes(30))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        schedule_tick(&db.app, &s, t + Duration::minutes(45))
            .await
            .unwrap(),
        1
    );
    // The app's own schedules (auto-finalize, session purge, file sweep) and handlers:
    // the session purge removes expired sessions.
    assert_eq!(
        schedule_tick(&db.app, &jobs::schedules(), OffsetDateTime::now_utc())
            .await
            .unwrap(),
        3
    );
    let user = common::add_user(
        &db,
        "sari",
        dentalicord::auth::Role::Assistant,
        "kopi susu di teras",
        false,
    )
    .await;
    let mut conn = db.app.acquire().await.unwrap();
    dentalicord::auth::session::create(&mut conn, user, true, &Default::default())
        .await
        .unwrap();
    sqlx::query("UPDATE session SET last_seen_at = now() - interval '1 hour'")
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    // The `tick` jobs have no handler in the app worker.
    sqlx::query("DELETE FROM job WHERE kind = 'tick'")
        .execute(&db.owner)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let files = dentalicord::files::Files::local(dir.path()).unwrap();
    let worker = jobs::app_worker(db.app.clone(), files);
    while worker.run_once().await.unwrap().is_some() {}
    let (done, sessions): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM job WHERE status = 'done'), (SELECT count(*) FROM session)",
    )
    .fetch_one(&db.app)
    .await
    .unwrap();
    assert_eq!((done, sessions), (3, 0));
    db.drop().await;
}

#[tokio::test]
async fn outbox_event_commits_with_its_transaction_and_is_insert_only() {
    let db = TestDb::migrated().await;
    let mut tx = db.app.begin().await.unwrap();
    outbox::record(&mut tx, OutboxEvent::PatientUpserted, 7)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let mut tx = db.app.begin().await.unwrap();
    let id = outbox::record(&mut tx, OutboxEvent::VisitFinalized, 8)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT event::text, entity_id FROM outbox_event")
            .fetch_all(&db.app)
            .await
            .unwrap();
    assert_eq!(rows, [("visit_finalized".into(), 8)]);

    // The runtime role may record delivery, but not change or delete the event.
    sqlx::query("UPDATE outbox_event SET sent_at = now(), attempts = 1 WHERE id = $1")
        .bind(id)
        .execute(&db.app)
        .await
        .unwrap();
    for sql in [
        "UPDATE outbox_event SET entity_id = 9",
        "DELETE FROM outbox_event",
    ] {
        let err = sqlx::query(sql).execute(&db.app).await.unwrap_err();
        assert_eq!(common::sqlstate(&err).as_deref(), Some("42501"), "{sql}");
    }
    db.drop().await;
}
