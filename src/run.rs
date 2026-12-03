//! The agent's process: the database, the collection, and the UI's listeners.

use std::sync::Arc;

use axum::Router;
use axum::routing::get;

use crate::app::App;
use crate::config::Config;

/// Listens on a unix socket (0660), replacing a socket left by an earlier run. Its group is its directory's: the
/// packaged directory is setgid to the UI's group.
fn bind_socket(path: &std::path::Path) -> Result<tokio::net::UnixListener, String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let listener =
        tokio::net::UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(listener)
}

/// Tells systemd the agent is ready (`Type=notify`), when it runs under systemd.
fn notify_ready() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let path = path.to_string_lossy().into_owned();
    let address = match path.strip_prefix('@') {
        Some(name) => SocketAddr::from_abstract_name(name.as_bytes()),
        None => SocketAddr::from_pathname(&path),
    };
    let sent =
        address.and_then(|a| UnixDatagram::unbound().and_then(|s| s.send_to_addr(b"READY=1", &a)));
    if let Err(e) = sent {
        tracing::warn!(error = %e, "Telling systemd the agent is ready failed");
    }
}

fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/ws", get(crate::rpc::upgrade))
        .route("/healthz", get(|| async { "ok" }))
        .fallback(crate::web::serve)
        .with_state(app)
}

pub async fn run(config: Config) -> Result<(), String> {
    let path = config.database();
    let pool = crate::db::open(&path).await?;
    let app = App::new(config, pool);
    app.run().await;

    let mut servers = tokio::task::JoinSet::new();
    if let Some(path) = app
        .config
        .ui
        .socket
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    {
        let listener = bind_socket(&path)?;
        // Only root, the agent's user and the socket's group: checked on every connection (see `peer`).
        let allowed =
            crate::peer::Allowed::of(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        tracing::info!(socket = %path.display(), uid = allowed.uid, gid = allowed.gid, "UI listening");
        let router = router(Arc::clone(&app));
        servers.spawn(async move {
            axum::serve(crate::peer::CheckedListener::new(listener, allowed), router)
                .await
                .map_err(|e| e.to_string())
        });
    }
    if let Some(listen) = app.config.ui.listen.clone() {
        let listener = tokio::net::TcpListener::bind(&listen)
            .await
            .map_err(|e| format!("{listen}: {e}"))?;
        tracing::warn!(%listen, "UI listening over TCP, without authentication");
        let router = router(Arc::clone(&app));
        servers.spawn(async move {
            axum::serve(listener, router)
                .await
                .map_err(|e| e.to_string())
        });
    }
    notify_ready();
    tracing::info!(version = crate::VERSION, database = %path.display(), "Ready");

    let stop = async {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = async { if let Some(t) = term.as_mut() { t.recv().await; } else { std::future::pending::<()>().await } } => {}
        }
    };
    tokio::select! {
        () = stop => {
            tracing::info!("Stopping");
            Ok(())
        }
        Some(result) = servers.join_next(), if !servers.is_empty() => {
            result.map_err(|e| e.to_string())?
        }
    }
}
