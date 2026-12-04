//! The server's process: the database, the collection through the agent, and the UI behind the [`Gate`].

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use crate::app::App;
use crate::config::Config;
use crate::gate::Gate;

/// `GET /api/status`: whether Spindle reaches the agent. The UI asks it over plain HTTP before it opens its
/// WebSocket again (a sign-in page or a stopped server shows here, where a failed WebSocket says nothing).
async fn status(State(app): State<Arc<App>>) -> Response {
    let mut response = Json(app.agent.status()).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn router(app: Arc<App>, gate: Arc<Gate>) -> Router {
    Router::new()
        .route("/api/ws", get(crate::rpc::upgrade))
        .route("/api/status", get(status))
        .route("/healthz", get(|| async { "ok" }))
        .fallback(crate::web::serve)
        .with_state(app)
        .layer(axum::middleware::from_fn_with_state(
            gate,
            crate::gate::admit,
        ))
}

pub async fn run(
    config: Config,
    gate: Gate,
    notify: Option<crate::notify::Settings>,
) -> Result<(), String> {
    let path = config.database.clone();
    let pool = crate::db::open(&path).await?;
    let listen = config.http.listen.clone();
    let app = App::new(config, pool, notify);
    app.run().await;

    gate.describe();
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("{listen}: {e}"))?;
    tracing::info!(version = crate::VERSION, database = %path.display(), %listen, agent = %app.config.agent.display(), "Ready");
    let router = router(Arc::clone(&app), Arc::new(gate));

    // As a container's PID 1 nothing stops it but its own handler: SIGTERM (docker stop) and SIGINT end it at once,
    // open WebSockets with it (the UI reconnects).
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    tokio::select! {
        served = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()) => {
            served.map_err(|e| e.to_string())
        }
        _ = term.recv() => {
            tracing::info!("Stopping");
            Ok(())
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("Stopping");
            Ok(())
        }
    }
}
