#![allow(clippy::unwrap_used)]

mod common;

use common::{TestDb, temp_key_path};
use dentalicord::crypto::{EncryptedColumn, Keyring, reencrypt};

#[tokio::test]
async fn server_refuses_to_start_without_the_key_file() {
    let missing = temp_key_path();
    let err = dentalicord::web::serve(
        "postgres://nobody:x@127.0.0.1:1/none",
        "127.0.0.1:0".parse().unwrap(),
        &missing,
        std::path::Path::new("/nonexistent-files-dir"),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("field key file"), "{err}");
}

fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

const SCRATCH: EncryptedColumn = EncryptedColumn {
    table: "scratch_identity",
    id_column: "id",
    enc_column: "phone_enc",
    blind_index: Some(("phone_bidx", "phone", digits)),
};

#[tokio::test]
async fn rotation_reencrypts_and_blind_index_still_matches() {
    let db = TestDb::migrated().await;
    sqlx::raw_sql(
        "CREATE TABLE scratch_identity (id bigint PRIMARY KEY, phone_enc bytea, phone_bidx bytea)",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    let mut keys = Keyring::generate();
    let aad = SCRATCH.aad();
    sqlx::query("INSERT INTO scratch_identity VALUES (1, $1, $2), (2, NULL, NULL)")
        .bind(keys.encrypt(&aad, "0812-3456-789"))
        .bind(keys.blind_index("phone", "08123456789"))
        .execute(&db.owner)
        .await
        .unwrap();

    keys.rotate();
    let mut tx = db.owner.begin().await.unwrap();
    assert_eq!(reencrypt(&mut tx, &keys, &[SCRATCH]).await.unwrap(), 1);
    tx.commit().await.unwrap();

    let (enc, bidx): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT phone_enc, phone_bidx FROM scratch_identity WHERE id = 1")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(Keyring::key_id_of(&enc), Some(2));
    assert_eq!(&*keys.decrypt(&aad, &enc).unwrap(), "0812-3456-789");
    // A search with the current keys finds the row again.
    let found: i64 = sqlx::query_scalar("SELECT id FROM scratch_identity WHERE phone_bidx = $1")
        .bind(keys.blind_index("phone", &digits("0812 3456 789")))
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(found, 1);
    assert_eq!(bidx, keys.blind_index("phone", "08123456789"));
    db.drop().await;
}

#[tokio::test]
async fn rotate_keys_command_keeps_old_keys_and_audits() {
    let db = TestDb::migrated().await;
    let path = temp_key_path();
    dentalicord::ops::gen_keys(&path).unwrap();
    assert!(
        dentalicord::ops::gen_keys(&path).is_err(),
        "never overwrites"
    );
    let old = Keyring::load(&path).unwrap();
    let ct = old.encrypt("t.c", "v");

    let (id, n) = dentalicord::ops::rotate_keys(&db.owner_url(), &path, false)
        .await
        .unwrap();
    assert_eq!((id, n), (2, 0));
    let new = Keyring::load(&path).unwrap();
    assert_eq!(new.sets().len(), 2);
    assert_eq!(&*new.decrypt("t.c", &ct).unwrap(), "v");

    let (action, entity_id): (String, Option<i64>) =
        sqlx::query_as("SELECT action::text, entity_id FROM audit_log")
            .fetch_one(&db.app)
            .await
            .unwrap();
    assert_eq!((action.as_str(), entity_id), ("key_rotate", Some(2)));
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    db.drop().await;
}

#[tokio::test]
async fn escrow_sheet_prints_once_per_key_set_unless_again() {
    let db = TestDb::migrated().await;
    let path = temp_key_path();
    dentalicord::ops::gen_keys(&path).unwrap();
    let url = db.owner_url();

    let sheet = dentalicord::ops::escrow_print(&url, &path, false)
        .await
        .unwrap();
    assert!(sheet.contains("Key set 1"));
    assert!(
        dentalicord::ops::escrow_print(&url, &path, false)
            .await
            .is_err()
    );
    dentalicord::ops::escrow_print(&url, &path, true)
        .await
        .unwrap();

    // After a rotation the new key set has not been printed yet.
    dentalicord::ops::rotate_keys(&url, &path, false)
        .await
        .unwrap();
    let sheet = dentalicord::ops::escrow_print(&url, &path, false)
        .await
        .unwrap();
    assert!(sheet.contains("Key set 1") && sheet.contains("Key set 2"));

    let reasons: Vec<Option<String>> =
        sqlx::query_scalar("SELECT reason FROM audit_log WHERE action = 'print' ORDER BY id")
            .fetch_all(&db.app)
            .await
            .unwrap();
    assert_eq!(reasons, vec![None, Some("reprint".into()), None]);
    let mut conn = db.app.acquire().await.unwrap();
    assert_eq!(dentalicord::audit::verify(&mut conn).await.unwrap(), Ok(4));
    drop(conn);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    db.drop().await;
}
