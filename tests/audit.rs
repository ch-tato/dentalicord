#![allow(clippy::unwrap_used)]

mod common;

use common::TestDb;
use dentalicord::audit::{self, AuditAction, AuditEntry, ChainBreak};

#[tokio::test]
async fn chain_verifies_and_any_altered_row_breaks_it() {
    let db = TestDb::migrated().await;
    let mut conn = db.app.acquire().await.unwrap();
    let mut ids = vec![];
    for (i, action) in [
        AuditAction::Login,
        AuditAction::LoginFailed,
        AuditAction::Logout,
    ]
    .into_iter()
    .enumerate()
    {
        let mut e = AuditEntry::new(action).entity("app_user", Some(7));
        e.changed_fields = Some(vec![format!("field{i}")]);
        e.ip = Some("10.0.0.2".into());
        ids.push(audit::record(&mut conn, &e).await.unwrap());
    }
    assert_eq!(audit::verify(&mut conn).await.unwrap(), Ok(3));

    // The runtime role cannot alter rows at all.
    assert!(
        sqlx::query("UPDATE audit_log SET ip = 'x'")
            .execute(&db.app)
            .await
            .is_err()
    );

    // An owner who bypasses the trigger still cannot hide the change.
    let mut owner = db.owner.acquire().await.unwrap();
    sqlx::raw_sql(
        "ALTER TABLE audit_log DISABLE TRIGGER audit_log_no_update_delete;
         UPDATE audit_log SET ip = '10.0.0.9' WHERE id = (SELECT min(id) + 1 FROM audit_log);",
    )
    .execute(&mut *owner)
    .await
    .unwrap();
    assert_eq!(
        audit::verify(&mut conn).await.unwrap(),
        Err(ChainBreak { id: ids[1] })
    );

    // Deleting a row breaks the link of the next one.
    sqlx::raw_sql("UPDATE audit_log SET ip = '10.0.0.2'; DELETE FROM audit_log WHERE id = (SELECT min(id) FROM audit_log);")
        .execute(&mut *owner)
        .await
        .unwrap();
    assert_eq!(
        audit::verify(&mut conn).await.unwrap(),
        Err(ChainBreak { id: ids[1] })
    );
    drop((conn, owner));
    db.drop().await;
}

#[tokio::test]
async fn concurrent_writers_keep_one_unbroken_chain() {
    let db = TestDb::migrated().await;
    let mut tasks = vec![];
    for _ in 0..2 {
        let pool = db.app.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..25 {
                let mut c = pool.acquire().await.unwrap();
                audit::record(&mut c, &AuditEntry::new(AuditAction::View))
                    .await
                    .unwrap();
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let mut conn = db.app.acquire().await.unwrap();
    assert_eq!(audit::verify(&mut conn).await.unwrap(), Ok(50));
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn entry_rolls_back_with_its_transaction() {
    let db = TestDb::migrated().await;
    let mut tx = db.app.begin().await.unwrap();
    audit::record(&mut tx, &AuditEntry::new(AuditAction::Create))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(n, 0);
    db.drop().await;
}
