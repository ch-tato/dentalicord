//! Operator commands (`dentalicord ops …`).

use sqlx::postgres::PgPoolOptions;

use crate::db::MIGRATOR;

/// Applies pending migrations as the owner role. Returns how many were applied;
/// a second run on an up-to-date database applies none.
pub async fn migrate(owner_database_url: &str) -> anyhow::Result<usize> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let before = applied_count(&pool).await?;
    MIGRATOR.run(&pool).await?;
    let after = applied_count(&pool).await?;
    pool.close().await;
    Ok(after.saturating_sub(before))
}

async fn applied_count(pool: &sqlx::PgPool) -> anyhow::Result<usize> {
    // The bookkeeping table does not exist before the first run.
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !exists {
        return Ok(0);
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(pool)
        .await?;
    Ok(usize::try_from(n)?)
}
