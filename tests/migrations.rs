#![allow(clippy::unwrap_used)]

mod common;

use common::{TestDb, sqlstate};

const INSUFFICIENT_PRIVILEGE: &str = "42501";

async fn insert_audit_row(pool: &sqlx::PgPool) {
    sqlx::query("INSERT INTO audit_log (action, entity_type, entity_id, hash) VALUES ('login', 'app_user', 1, 'h1')")
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn migrate_creates_schema_and_second_run_is_a_noop() {
    let db = TestDb::empty().await;
    let url = db.owner_url();

    let first = dentalicord::ops::migrate(&url).await.unwrap();
    assert!(first >= 1, "first run applies the migrations");
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('audit_log') IS NOT NULL")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert!(exists);

    let second = dentalicord::ops::migrate(&url).await.unwrap();
    assert_eq!(second, 0, "second run applies nothing");

    db.drop().await;
}

#[tokio::test]
async fn app_role_can_insert_and_read_audit_log() {
    let db = TestDb::migrated().await;
    insert_audit_row(&db.app).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(n, 1);
    db.drop().await;
}

#[tokio::test]
async fn app_role_cannot_update_delete_or_truncate_audit_log() {
    let db = TestDb::migrated().await;
    insert_audit_row(&db.app).await;

    for stmt in [
        "UPDATE audit_log SET reason = 'x'",
        "DELETE FROM audit_log",
        "TRUNCATE audit_log",
    ] {
        let err = sqlx::query(stmt).execute(&db.app).await.unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "{stmt}"
        );
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(n, 1, "row untouched");
    db.drop().await;
}

#[tokio::test]
async fn even_the_owner_cannot_change_audit_rows() {
    let db = TestDb::migrated().await;
    insert_audit_row(&db.owner).await;

    for stmt in [
        "UPDATE audit_log SET reason = 'x'",
        "DELETE FROM audit_log",
        "TRUNCATE audit_log",
    ] {
        let err = sqlx::query(stmt).execute(&db.owner).await.unwrap_err();
        let msg = err.as_database_error().unwrap().message().to_owned();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some("23001"),
            "{stmt}: trigger, not a grant"
        );
        assert!(msg.contains("insert-only"), "{stmt}: {msg}");
    }
    db.drop().await;
}

#[tokio::test]
async fn app_role_cannot_change_the_schema() {
    let db = TestDb::migrated().await;
    for stmt in [
        "CREATE TABLE sneaky (id int)",
        "DROP TABLE audit_log",
        "ALTER TABLE audit_log DISABLE TRIGGER ALL",
    ] {
        let err = sqlx::query(stmt).execute(&db.app).await.unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "{stmt}"
        );
    }
    db.drop().await;
}

#[tokio::test]
async fn changed_fields_must_be_a_list_of_names() {
    let db = TestDb::migrated().await;
    let err = sqlx::query(
        r#"INSERT INTO audit_log (action, changed_fields, hash) VALUES ('update', '{"nik": "x"}', 'h')"#,
    )
    .execute(&db.app)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&err).as_deref(), Some("23514"), "check violation");
    db.drop().await;
}
