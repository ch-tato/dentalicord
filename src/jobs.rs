//! Background jobs in PostgreSQL (D-054).
//!
//! Workers claim due jobs with `FOR UPDATE SKIP LOCKED` and take a lease, so two workers
//! never run the same job and a job whose worker died is claimed again once the lease
//! runs out. A failed job is retried with exponential backoff and marked dead after
//! [`MAX_ATTEMPTS`]. Payloads hold ids only; errors are stored as a short kind, never text
//! that could contain patient data.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use sqlx::{PgConnection, PgPool};
use time::{Duration, OffsetDateTime, Time, UtcOffset};

pub const MAX_ATTEMPTS: i32 = 8;
pub const BASE_DELAY: Duration = Duration::seconds(30);
pub const MAX_DELAY: Duration = Duration::hours(1);
/// Longer than any job should take; a job still running after it may run twice.
pub const LEASE: Duration = Duration::minutes(10);

/// Wait before the next try after `attempts` failed tries: 30 s, 1 min, 2 min, … capped at 1 h.
pub fn backoff(attempts: i32) -> Duration {
    let doublings = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(16);
    (BASE_DELAY * 2_i32.pow(doublings)).min(MAX_DELAY)
}

/// Queues a job in the caller's transaction, due at `run_at` (now if None).
pub async fn enqueue(
    conn: &mut PgConnection,
    kind: &str,
    payload: serde_json::Value,
    run_at: Option<OffsetDateTime>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO job (kind, payload, run_at) VALUES ($1, $2, COALESCE($3, now())) RETURNING id",
        kind,
        payload,
        run_at
    )
    .fetch_one(conn)
    .await
}

/// A failed run, described by a short machine-readable kind (e.g. `db`, `timeout`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobError {
    pub kind: &'static str,
}

impl From<sqlx::Error> for JobError {
    fn from(_: sqlx::Error) -> Self {
        JobError { kind: "db" }
    }
}

pub struct JobCtx {
    pub db: PgPool,
    pub id: i64,
    pub payload: serde_json::Value,
}

type BoxFut = Pin<Box<dyn Future<Output = Result<(), JobError>> + Send>>;
type Handler = Arc<dyn Fn(JobCtx) -> BoxFut + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ran {
    Done,
    Retry,
    Dead,
}

#[derive(Clone)]
pub struct Worker {
    db: PgPool,
    handlers: HashMap<String, Handler>,
}

impl Worker {
    pub fn new(db: PgPool) -> Self {
        Self {
            db,
            handlers: HashMap::new(),
        }
    }

    pub fn handle<F, Fut>(mut self, kind: &str, f: F) -> Self
    where
        F: Fn(JobCtx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), JobError>> + Send + 'static,
    {
        self.handlers
            .insert(kind.to_owned(), Arc::new(move |ctx| Box::pin(f(ctx))));
        self
    }

    /// Claims and runs one due job. `None` when nothing is due.
    pub async fn run_once(&self) -> Result<Option<(i64, Ran)>, sqlx::Error> {
        let lease_until = OffsetDateTime::now_utc() + LEASE;
        let Some(job) = sqlx::query!(
            r#"UPDATE job SET status = 'running', attempts = attempts + 1, locked_until = $1
               WHERE id = (
                   SELECT id FROM job
                   WHERE (status = 'pending' AND run_at <= now())
                      OR (status = 'running' AND locked_until < now())
                   ORDER BY run_at, id
                   FOR UPDATE SKIP LOCKED
                   LIMIT 1)
               RETURNING id, kind, payload, attempts"#,
            lease_until
        )
        .fetch_optional(&self.db)
        .await?
        else {
            return Ok(None);
        };

        let result = match self.handlers.get(&job.kind) {
            Some(h) => {
                h(JobCtx {
                    db: self.db.clone(),
                    id: job.id,
                    payload: job.payload,
                })
                .await
            }
            None => Err(JobError {
                kind: "unknown_kind",
            }),
        };

        let ran = match result {
            Ok(()) => {
                sqlx::query!(
                    r#"UPDATE job SET status = 'done', finished_at = now(), locked_until = NULL
                       WHERE id = $1"#,
                    job.id
                )
                .execute(&self.db)
                .await?;
                Ran::Done
            }
            Err(e) if job.attempts >= MAX_ATTEMPTS => {
                tracing::warn!(job_id = job.id, kind = %job.kind, error_kind = e.kind, "job dead");
                sqlx::query!(
                    r#"UPDATE job SET status = 'dead', finished_at = now(), locked_until = NULL,
                              last_error_kind = $2
                       WHERE id = $1"#,
                    job.id,
                    e.kind
                )
                .execute(&self.db)
                .await?;
                Ran::Dead
            }
            Err(e) => {
                tracing::info!(job_id = job.id, kind = %job.kind, error_kind = e.kind, attempts = job.attempts, "job failed; will retry");
                sqlx::query!(
                    r#"UPDATE job SET status = 'pending', run_at = $2, locked_until = NULL,
                              last_error_kind = $3
                       WHERE id = $1"#,
                    job.id,
                    OffsetDateTime::now_utc() + backoff(job.attempts),
                    e.kind
                )
                .execute(&self.db)
                .await?;
                Ran::Retry
            }
        };
        Ok(Some((job.id, ran)))
    }

    /// Runs jobs until the task is dropped; polls every second when idle.
    pub async fn run(self) {
        loop {
            match self.run_once().await {
                Ok(Some(_)) => continue,
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "job worker: database error"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}

/// Western Indonesia Time; Indonesia has no daylight saving time.
pub const WIB: UtcOffset = match UtcOffset::from_hms(7, 0, 0) {
    Ok(o) => o,
    Err(_) => UtcOffset::UTC,
};

#[derive(Debug, Clone, Copy)]
pub enum Every {
    /// Once a day at this WIB time.
    DailyWib(Time),
    /// On multiples of this interval since the Unix epoch.
    Interval(Duration),
}

#[derive(Debug, Clone, Copy)]
pub struct Schedule {
    pub kind: &'static str,
    pub every: Every,
}

/// The most recent scheduled time at or before `now`.
pub fn latest_due(every: Every, now: OffsetDateTime) -> OffsetDateTime {
    match every {
        Every::DailyWib(at) => {
            let local = now.to_offset(WIB);
            let today = local.replace_time(at);
            if today <= local {
                today
            } else {
                today - Duration::days(1)
            }
        }
        Every::Interval(d) => {
            let step = d.whole_seconds().max(1);
            let t = now.unix_timestamp();
            OffsetDateTime::from_unix_timestamp(t - t.rem_euclid(step)).unwrap_or(now)
        }
    }
}

/// Queues the latest due occurrence of each schedule, once: a run missed while the
/// server was down still happens (late) when it comes back.
pub async fn schedule_tick(
    pool: &PgPool,
    schedules: &[Schedule],
    now: OffsetDateTime,
) -> Result<u64, sqlx::Error> {
    let mut queued = 0;
    for s in schedules {
        let due = latest_due(s.every, now);
        let key = format!("{}@{}", s.kind, due.unix_timestamp());
        queued += sqlx::query!(
            r#"INSERT INTO job (kind, run_at, dedupe_key) VALUES ($1, $2, $3)
               ON CONFLICT (dedupe_key) DO NOTHING"#,
            s.kind,
            due,
            key
        )
        .execute(pool)
        .await?
        .rows_affected();
    }
    Ok(queued)
}

pub const AUTO_FINALIZE: &str = "auto_finalize";
/// D-038: drafts still open at this WIB time are finalized.
pub const AUTO_FINALIZE_AT: Time = time::macros::time!(23:59);
pub const PURGE_SESSIONS: &str = "purge_sessions";
pub const SWEEP_FILES: &str = "sweep_files";
/// Files younger than this are never swept (an upload may still be saving its row).
pub const SWEEP_MIN_AGE: Duration = Duration::days(1);

/// The app's recurring jobs.
pub fn schedules() -> Vec<Schedule> {
    vec![
        // D-038: drafts still open at 23:59 WIB are finalized.
        Schedule {
            kind: AUTO_FINALIZE,
            every: Every::DailyWib(AUTO_FINALIZE_AT),
        },
        Schedule {
            kind: PURGE_SESSIONS,
            every: Every::Interval(Duration::hours(1)),
        },
        // D-078: stored files no row refers to.
        Schedule {
            kind: SWEEP_FILES,
            every: Every::Interval(Duration::weeks(1)),
        },
    ]
}

/// The worker with the app's job handlers.
pub fn app_worker(db: PgPool, files: crate::files::Files) -> Worker {
    Worker::new(db)
        // D-038, D-080: finalize every draft that passes the checks; blocked drafts stay
        // open and show on the Admin dashboard.
        .handle(AUTO_FINALIZE, |ctx| async move {
            let now = OffsetDateTime::now_utc();
            let cutoff = latest_due(Every::DailyWib(AUTO_FINALIZE_AT), now);
            let (done, blocked) = crate::visits::lifecycle::auto_finalize(&ctx.db, cutoff, now)
                .await
                .map_err(|_| JobError {
                    kind: "auto_finalize",
                })?;
            tracing::info!(finalized = done, blocked, "drafts auto-finalized");
            Ok(())
        })
        .handle(PURGE_SESSIONS, |ctx| async move {
            let n = crate::auth::session::purge_expired(&ctx.db).await?;
            tracing::info!(purged = n, "expired sessions purged");
            Ok(())
        })
        .handle(SWEEP_FILES, move |ctx| {
            let files = files.clone();
            async move {
                let n = files
                    .sweep_orphans(&ctx.db, SWEEP_MIN_AGE)
                    .await
                    .map_err(|_| JobError { kind: "files" })?;
                tracing::info!(removed = n, "unreferenced files swept");
                Ok(())
            }
        })
}

/// Starts the worker and the scheduler (checks schedules every 30 s).
pub fn spawn(db: PgPool, files: crate::files::Files) -> Vec<tokio::task::JoinHandle<()>> {
    let worker = tokio::spawn(app_worker(db.clone(), files).run());
    let scheduler = tokio::spawn(async move {
        let schedules = schedules();
        loop {
            if let Err(e) = schedule_tick(&db, &schedules, OffsetDateTime::now_utc()).await {
                tracing::warn!(error = %e, "scheduler: database error");
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
    vec![worker, scheduler]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn backoff_doubles_from_30s_and_caps_at_an_hour() {
        let secs: Vec<i64> = (1..=9).map(|a| backoff(a).whole_seconds()).collect();
        assert_eq!(secs, [30, 60, 120, 240, 480, 960, 1920, 3600, 3600]);
    }

    #[test]
    fn daily_schedule_is_in_wib() {
        let every = Every::DailyWib(time::macros::time!(23:59));
        // 17:00 UTC = 00:00 WIB the next day: the 23:59 WIB run 1 minute earlier is due.
        assert_eq!(
            latest_due(every, datetime!(2026-12-14 17:00 UTC)),
            datetime!(2026-12-14 16:59 UTC)
        );
        // 16:58 UTC = 23:58 WIB: today's run is not due yet, yesterday's is the latest.
        assert_eq!(
            latest_due(every, datetime!(2026-12-14 16:58 UTC)),
            datetime!(2026-12-13 16:59 UTC)
        );
        let hourly = Every::Interval(Duration::hours(1));
        assert_eq!(
            latest_due(hourly, datetime!(2026-12-14 10:42:13 UTC)),
            datetime!(2026-12-14 10:00 UTC)
        );
    }
}
