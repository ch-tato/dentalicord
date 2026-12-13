//! HTTP layer.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use std::path::Path;
use std::sync::Arc;

use sqlx::PgPool;

use crate::crypto::Keyring;
use crate::db;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub keys: Arc<Keyring>,
}

/// All routes. `/healthz` is public by design: it reveals only up/down.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .with_state(state)
}

/// 200 when the database answers within 2 s, otherwise 503. Used by the container
/// health check, so a release whose app cannot reach the database is rolled back.
async fn healthz(State(state): State<AppState>) -> StatusCode {
    match tokio::time::timeout(Duration::from_secs(2), db::ping(&state.db)).await {
        Ok(Ok(())) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub async fn serve(database_url: &str, bind: SocketAddr, key_file: &Path) -> anyhow::Result<()> {
    // Refuse to start without field keys (D-050), before touching the network.
    let keys = Arc::new(Keyring::load(key_file)?);
    let pool = db::app_pool_lazy(database_url)?;
    if let Err(err) = db::ping(&pool).await {
        tracing::warn!(error = %err, "database not reachable at start; /healthz reports 503 until it is");
    }
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    axum::serve(listener, router(AppState { db: pool, keys }))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
    tracing::info!("shutting down");
}
