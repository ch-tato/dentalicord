//! Database pools and migrations.
//!
//! Two roles (D-052): `dentalicord_owner` owns the schema and runs migrations;
//! `dentalicord_app` is the runtime role with only the grants each migration gives it.

use std::time::Duration;

use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

/// Migrations embedded in the binary.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Pool for the runtime role. Connects lazily so the server can start (and report
/// unhealthy) while the database is still coming up.
pub fn app_pool_lazy(database_url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(3))
        .connect_lazy(database_url)
}

/// Cheapest round trip that proves the database answers.
pub async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT 1 AS "one!""#)
        .fetch_one(pool)
        .await?;
    Ok(())
}
