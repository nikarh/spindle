//! Who may use the UI: only requests an authenticating reverse proxy forwarded ([`Gate`]), from one of its addresses
//! (`http.trusted_proxies`, required), and with `http.user_header` only those naming the user it authenticated
//! (Authelia's forward auth sets `Remote-User`). Spindle is meant to run in a container on a network only that
//! reverse proxy reaches; a debug build alone can run without a trusted proxy, for development.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ipnet::IpNet as Net;

/// Which requests Spindle answers: only those from a trusted reverse proxy's addresses, and with a user header
/// configured only those that name a user. `/healthz` is always answered: the container's healthcheck asks it.
#[derive(Debug, Clone, Default)]
pub struct Gate {
    trusted: Vec<Net>,
    header: Option<HeaderName>,
}

impl Gate {
    /// Only requests from `trusted` addresses (at least one), carrying a non-empty `header` when one is given.
    pub fn new(trusted: Vec<Net>, header: Option<&str>) -> Result<Self, String> {
        if trusted.is_empty() {
            return Err(
                "http.trusted_proxies ($SPINDLE_TRUSTED_PROXIES) is required: the addresses of the reverse proxy that \
                 authenticates users (whoever else reaches the UI controls the disks' tests and scrubs)"
                    .to_owned(),
            );
        }
        let header = header
            .map(|h| {
                HeaderName::try_from(h.trim()).map_err(|e| format!("http.user_header {h:?}: {e}"))
            })
            .transpose()?;
        Ok(Self { trusted, header })
    }

    /// Every request, from anywhere: for development only, so only in debug builds.
    #[cfg(debug_assertions)]
    #[must_use]
    pub fn insecure_for_development() -> Self {
        Self::default()
    }

    /// Whether a request for `path` from `peer` with `headers` may pass.
    fn admits(&self, path: &str, peer: IpAddr, headers: &HeaderMap) -> bool {
        if path == "/healthz" {
            return true;
        }
        // Only `insecure_for_development` (debug builds) has no trusted proxy.
        if self.trusted.is_empty() {
            return cfg!(debug_assertions);
        }
        // An IPv4 peer of a dual-stack socket arrives as ::ffff:a.b.c.d.
        let peer = match peer {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(peer, IpAddr::V4),
            v4 @ IpAddr::V4(_) => v4,
        };
        self.trusted.iter().any(|n| n.contains(&peer))
            && self.header.as_ref().is_none_or(|header| {
                headers
                    .get(header)
                    .is_some_and(|v| !v.as_bytes().trim_ascii().is_empty())
            })
    }
}

/// Refuses what the [`Gate`] doesn't admit, before anything else sees it.
pub async fn admit(
    State(gate): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    if gate.admits(request.uri().path(), peer.ip(), request.headers()) {
        next.run(request).await
    } else {
        tracing::warn!(peer = %peer, path = request.uri().path(), "Refused a request not forwarded by a trusted proxy with a user");
        (StatusCode::FORBIDDEN, "forbidden\n").into_response()
    }
}

impl Gate {
    /// From the configuration: `http.trusted_proxies` and `http.user_header`.
    pub fn from_config(http: &crate::config::Http) -> Result<Self, String> {
        let trusted = http
            .trusted_proxies
            .iter()
            .map(|t| {
                t.parse()
                    .map_err(|e| format!("http.trusted_proxies {t:?}: {e}"))
            })
            .collect::<Result<Vec<_>, String>>()?;
        Self::new(trusted, http.user_header.as_deref())
    }

    /// Logs what passes, and warns of what lets too much pass.
    pub fn describe(&self) {
        if self.trusted.is_empty() {
            tracing::warn!(
                "Development build without a trusted proxy: whoever reaches Spindle controls the disks' tests and scrubs"
            );
            return;
        }
        tracing::info!(trusted = ?self.trusted, header = ?self.header, "Only requests forwarded by a trusted proxy are answered");
        if self.header.is_none() {
            tracing::warn!(
                "No http.user_header: any request from the trusted proxy's addresses passes, authenticated or not"
            );
        }
        if !in_container() {
            tracing::warn!(
                "This doesn't look like a container: anything on this host that reaches Spindle's port controls the \
                 disks' tests and scrubs. Run it in a container, on a network only the reverse proxy reaches"
            );
        }
    }
}

/// Whether this process runs in a container: as its PID 1, or where Docker or Podman leave their marks.
fn in_container() -> bool {
    std::process::id() == 1
        || Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
}

/// `spindle healthcheck`: a plain HTTP GET of `url`'s path at its address, healthy on a 200 (an image `FROM scratch`
/// has no curl).
pub fn healthcheck(address: SocketAddr, path: &str) -> bool {
    use std::io::{Read, Write};
    let Ok(mut stream) =
        std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(3))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let request = format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).is_ok() && head.starts_with(b"HTTP/1.1 200")
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn the_gate_admits_only_a_trusted_proxy_with_a_user() {
        let any: IpAddr = "203.0.113.9".parse().unwrap();
        // Development builds only (tests are one).
        assert!(Gate::insecure_for_development().admits("/api/ws", any, &HeaderMap::new()));
        assert!(Gate::new(Vec::new(), Some("Remote-User")).is_err());
        assert!(Gate::new(Vec::new(), None).is_err());
        // A trusted proxy without a user header: its addresses only.
        let addresses = Gate::new(vec!["198.51.100.248/29".parse().unwrap()], None).unwrap();
        assert!(addresses.admits(
            "/api/ws",
            "198.51.100.249".parse().unwrap(),
            &HeaderMap::new()
        ));
        assert!(!addresses.admits("/api/ws", any, &HeaderMap::new()));

        let gate = Gate::new(
            vec!["198.51.100.248/29".parse().unwrap()],
            Some("Remote-User"),
        )
        .unwrap();
        let traefik: IpAddr = "198.51.100.249".parse().unwrap();
        let mut user = HeaderMap::new();
        user.insert("remote-user", HeaderValue::from_static("alice"));
        let mut blank = HeaderMap::new();
        blank.insert("remote-user", HeaderValue::from_static("  "));
        assert!(gate.admits("/api/ws", traefik, &user));
        assert!(gate.admits("/", traefik, &user));
        // Mapped IPv4 of a dual-stack socket.
        assert!(gate.admits(
            "/api/status",
            "::ffff:198.51.100.249".parse().unwrap(),
            &user
        ));
        assert!(!gate.admits("/api/ws", traefik, &HeaderMap::new()));
        assert!(!gate.admits("/api/ws", traefik, &blank));
        assert!(!gate.admits("/api/ws", any, &user));
        assert!(!gate.admits("/api/status", any, &user));
        // The container's healthcheck, from anywhere and without a user.
        assert!(gate.admits("/healthz", "127.0.0.1".parse().unwrap(), &HeaderMap::new()));

        assert!(Gate::new(vec!["10.0.0.0/8".parse().unwrap()], Some("bad header")).is_err());
    }
}
