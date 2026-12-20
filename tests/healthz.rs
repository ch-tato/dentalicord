#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::TestDb;
use dentalicord::web::{AppState, router};
use tower::ServiceExt;

async fn get_healthz(state: AppState) -> StatusCode {
    router(state)
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn healthz_is_200_when_the_database_answers() {
    let db = TestDb::migrated().await;
    assert_eq!(
        get_healthz(AppState {
            db: db.app.clone(),
            keys: std::sync::Arc::new(dentalicord::crypto::Keyring::generate()),
            files: dentalicord::files::Files::new(std::sync::Arc::new(
                object_store::memory::InMemory::new(),
            )),
        })
        .await,
        StatusCode::OK
    );
    db.drop().await;
}

#[tokio::test]
async fn healthz_is_503_when_the_database_is_down() {
    // Nothing listens on port 1.
    let pool = dentalicord::db::app_pool_lazy("postgres://nobody:x@127.0.0.1:1/none").unwrap();
    assert_eq!(
        get_healthz(AppState {
            db: pool,
            keys: std::sync::Arc::new(dentalicord::crypto::Keyring::generate()),
            files: dentalicord::files::Files::new(std::sync::Arc::new(
                object_store::memory::InMemory::new(),
            )),
        })
        .await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn healthcheck_command_probes_a_running_server() {
    let db = TestDb::migrated().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        db: db.app.clone(),
        keys: std::sync::Arc::new(dentalicord::crypto::Keyring::generate()),
        files: dentalicord::files::Files::new(std::sync::Arc::new(
            object_store::memory::InMemory::new(),
        )),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    dentalicord::healthcheck::check(&addr).await.unwrap();

    server.abort();
    db.drop().await;
}

#[tokio::test]
async fn healthcheck_command_fails_without_a_server() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    drop(listener);
    assert!(dentalicord::healthcheck::check(&addr).await.is_err());
}

/// Pages link the stylesheet and scripts with a content version, so a new build is never
/// hidden behind a cached old copy; the files themselves may be cached for a year.
#[tokio::test]
async fn static_assets_are_linked_with_a_content_version() {
    let db = TestDb::migrated().await;
    let st = common::state(&db);
    let v = dentalicord::web::asset_version();
    assert_eq!(v.len(), 12);
    let login = common::Client::new(st.clone()).get("/login").await;
    assert!(login.body.contains(&format!("/static/app.css?v={v}")));
    assert!(login.body.contains(&format!("/static/app.js?v={v}")));
    assert!(
        login
            .body
            .contains(&format!("/static/fonts/source-serif-4-latin.woff2?v={v}"))
    );
    assert!(
        login
            .body
            .contains(&format!("/static/fonts/inter-latin.woff2?v={v}"))
    );
    for path in [
        "/static/app.css",
        "/static/app.js",
        "/static/dc-odontogram.js",
        "/static/fonts/source-serif-4-latin.woff2",
        "/static/fonts/inter-latin.woff2",
    ] {
        let r = router(st.clone())
            .oneshot(
                Request::get(format!("{path}?v={v}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            r.headers()["cache-control"].to_str().unwrap(),
            "max-age=31536000, immutable"
        );
    }
    db.drop().await;
}
