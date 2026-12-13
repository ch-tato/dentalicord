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
            .max_connections(2)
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
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#,
            self.name
        )))
        .execute(&mut admin)
        .await
        .unwrap();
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
