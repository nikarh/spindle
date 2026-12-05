//! Notifications through an ntfy server: problems, and self-tests and scrubs as they start and finish. What happens
//! is turned into a message here and queued; one task sends the queue, trying again a few times before it gives a
//! message up, so neither the readings nor the schedule ever wait for the server.

use std::sync::Arc;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header;
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls;

use crate::api::ScrubErrors;
use crate::config::{self, Phases, Priority};
use crate::health::{Finding, Level};

/// Messages waiting to be sent; more are dropped.
const QUEUE: usize = 64;
/// How long one attempt to send may take.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The waits before the attempts after the first.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

/// What a notification is about: it decides whether it is sent, and with what priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A problem: a disk worse, a counter that rose, the agent out of reach.
    Error,
    /// Something that is no longer a problem (the agent answers again): sent when problems are.
    Recovered,
    TestStarted,
    TestFinished,
    ScrubStarted,
    ScrubFinished,
}

/// The page a message opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Overview,
    Disk(i64),
    Filesystem(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub kind: Kind,
    /// A test or scrub that ended badly (failed, found errors): sent as a problem, also when the finishes of its
    /// kind aren't sent.
    pub problem: bool,
    pub title: String,
    pub message: String,
    /// An ntfy tag: an emoji's short name.
    pub tag: &'static str,
    pub target: Target,
}

/// What is posted to the server: ntfy's JSON publishing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub topic: String,
    pub title: String,
    pub message: String,
    pub priority: u8,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click: Option<String>,
}

/// Where messages go.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Endpoint {
    tls: bool,
    /// The host to connect to (without an IPv6 address' brackets).
    host: String,
    port: u16,
    /// The `Host` header.
    authority: String,
    path: String,
}

impl Endpoint {
    fn parse(url: &str) -> Result<Self, String> {
        let bad = |why: &str| format!("notify.url {url:?}: {why}");
        let uri: hyper::Uri = url
            .trim()
            .parse()
            .map_err(|e: hyper::http::uri::InvalidUri| bad(&e.to_string()))?;
        let tls = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => false,
            _ => return Err(bad("expected http:// or https://")),
        };
        let authority = uri
            .authority()
            .ok_or_else(|| bad("no host"))?
            .as_str()
            .to_owned();
        if authority.contains('@') {
            return Err(bad("put the credentials in notify.token, not the address"));
        }
        let host = uri
            .host()
            .ok_or_else(|| bad("no host"))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        if uri.query().is_some() {
            return Err(bad("no query, please"));
        }
        let path = match uri.path() {
            "" => "/".to_owned(),
            path => path.to_owned(),
        };
        Ok(Self {
            tls,
            host,
            port,
            authority,
            path,
        })
    }
}

/// The notifications' settings in effect.
#[derive(Debug, Clone)]
pub struct Settings {
    endpoint: Endpoint,
    url: String,
    token: Option<String>,
    topic: String,
    link: Option<String>,
    errors: bool,
    tests: Phases,
    scrubs: Phases,
    error_priority: Priority,
    start_priority: Priority,
    finish_priority: Priority,
}

impl Settings {
    /// The settings of the configuration, `None` without a server. The token file is read here.
    pub fn from_config(c: &config::Notify) -> Result<Option<Self>, String> {
        let Some(url) = c.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) else {
            return Ok(None);
        };
        let endpoint = Endpoint::parse(url)?;
        let token = match (&c.token, &c.token_file) {
            (Some(_), Some(_)) => {
                return Err("notify.token and notify.token_file are both set: set one".to_owned());
            }
            (Some(token), None) => Some(token.trim().to_owned()),
            (None, Some(path)) => Some(
                std::fs::read_to_string(path)
                    .map_err(|e| format!("notify.token_file {}: {e}", path.display()))?
                    .trim()
                    .to_owned(),
            ),
            (None, None) => None,
        }
        .filter(|t| !t.is_empty());
        if let Some(token) = &token
            && header::HeaderValue::from_str(&format!("Bearer {token}")).is_err()
        {
            return Err(
                "notify.token: not a token (it has characters a header can't hold)".to_owned(),
            );
        }
        let topic = c.topic.trim();
        if topic.is_empty() || topic.contains('/') {
            return Err(format!("notify.topic {topic:?}: expected a topic name"));
        }
        let link = c
            .link
            .as_deref()
            .map(|l| l.trim().trim_end_matches('/'))
            .filter(|l| !l.is_empty())
            .map(str::to_owned);
        if let Some(link) = &link
            && !(link.starts_with("https://") || link.starts_with("http://"))
        {
            return Err(format!(
                "notify.link {link:?}: expected http:// or https://"
            ));
        }
        Ok(Some(Self {
            endpoint,
            url: url.to_owned(),
            token,
            topic: topic.to_owned(),
            link,
            errors: c.errors,
            tests: c.tests,
            scrubs: c.scrubs,
            error_priority: c.error_priority,
            start_priority: c.start_priority,
            finish_priority: c.finish_priority,
        }))
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The priority a notification is sent with, `None` when it isn't sent.
    fn priority(&self, n: &Notification) -> Option<Priority> {
        let problem = n.problem && self.errors;
        let (wanted, priority) = match n.kind {
            Kind::Error => (self.errors, self.error_priority),
            Kind::Recovered => (self.errors, self.finish_priority),
            Kind::TestStarted => (self.tests.start(), self.start_priority),
            Kind::ScrubStarted => (self.scrubs.start(), self.start_priority),
            Kind::TestFinished | Kind::ScrubFinished if problem => (true, self.error_priority),
            Kind::TestFinished => (self.tests.finish(), self.finish_priority),
            Kind::ScrubFinished => (self.scrubs.finish(), self.finish_priority),
        };
        wanted.then_some(priority)
    }

    /// The message of a notification, `None` when it isn't sent. `host` is a tag of every message.
    pub fn message(&self, n: &Notification, host: &str) -> Option<Message> {
        let priority = self.priority(n)?;
        let click = self.link.as_ref().map(|link| match n.target {
            Target::Overview => format!("{link}/"),
            Target::Disk(id) => format!("{link}/#/disk?id={id}"),
            Target::Filesystem(id) => format!("{link}/#/filesystem?id={id}"),
        });
        let tags = [n.tag, host]
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        Some(Message {
            topic: self.topic.clone(),
            title: n.title.clone(),
            message: n.message.clone(),
            priority: priority.0,
            tags,
            click,
        })
    }
}

/// Sends notifications, when they are configured: cheap to clone, and never waits.
#[derive(Clone, Default)]
pub struct Notifier {
    inner: Option<Arc<Inner>>,
}

struct Inner {
    settings: Settings,
    /// Named in every message: the agent's host once it says it.
    host: std::sync::Mutex<String>,
    queue: mpsc::Sender<Message>,
}

impl Notifier {
    /// Starts the task that sends the messages (none without settings). `host` names this host in every message.
    pub fn start(settings: Option<Settings>, host: &str) -> Self {
        let Some(settings) = settings else {
            return Self::default();
        };
        let (queue, mut messages) = mpsc::channel::<Message>(QUEUE);
        let client = Client::new(&settings, RETRIES.to_vec());
        tracing::info!(
            url = settings.url,
            topic = settings.topic,
            "Notifications go to ntfy"
        );
        tokio::spawn(async move {
            while let Some(message) = messages.recv().await {
                client.deliver(&message).await;
            }
        });
        Self {
            inner: Some(Arc::new(Inner {
                settings,
                host: std::sync::Mutex::new(host.to_owned()),
                queue,
            })),
        }
    }

    /// A notifier whose messages are received here rather than sent.
    #[cfg(test)]
    pub fn channel(settings: Settings, host: &str) -> (Self, mpsc::Receiver<Message>) {
        let (queue, messages) = mpsc::channel(QUEUE);
        let notifier = Self {
            inner: Some(Arc::new(Inner {
                settings,
                host: std::sync::Mutex::new(host.to_owned()),
                queue,
            })),
        };
        (notifier, messages)
    }

    /// Names `host` in the messages from now on.
    pub fn set_host(&self, host: &str) {
        if let Some(inner) = &self.inner {
            let mut slot = inner
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *slot != host {
                tracing::info!(host, "Messages name the agent's host");
                host.clone_into(&mut slot);
            }
        }
    }

    /// Queues a notification, if notifications of its kind are on. A full queue drops it.
    pub fn send(&self, n: &Notification) {
        let Some(inner) = &self.inner else { return };
        let host = inner
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(message) = inner.settings.message(n, &host) else {
            return;
        };
        if let Err(e) = inner.queue.try_send(message) {
            tracing::warn!(title = n.title, error = %e, "A notification was dropped: too many wait to be sent");
        }
    }
}

/// Why a message wasn't sent.
#[derive(Debug)]
pub enum Failure {
    /// Worth trying again: no connection, a timeout, the server's own trouble.
    Transient(String),
    /// The server refused it (a wrong token or topic): trying again won't help.
    Refused(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transient(e) | Self::Refused(e) => f.write_str(e),
        }
    }
}

/// Posts messages to the ntfy server.
pub struct Client {
    endpoint: Endpoint,
    token: Option<String>,
    tls: Option<TlsConnector>,
    retries: Vec<Duration>,
}

impl Client {
    pub fn new(settings: &Settings, retries: Vec<Duration>) -> Self {
        let tls = settings.endpoint.tls.then(|| {
            // The image has no CA store of its own: Mozilla's roots are built in.
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let provider = rustls::crypto::aws_lc_rs::default_provider();
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .map(|b| b.with_root_certificates(roots).with_no_client_auth());
            match config {
                Ok(config) => Some(TlsConnector::from(Arc::new(config))),
                Err(e) => {
                    tracing::error!(error = %e, "TLS for notifications can't be set up");
                    None
                }
            }
        });
        Self {
            endpoint: settings.endpoint.clone(),
            token: settings.token.clone(),
            tls: tls.flatten(),
            retries,
        }
    }

    /// Sends a message, trying again after each of the waits when that may help; else gives it up with a warning.
    pub async fn deliver(&self, message: &Message) {
        let mut waits = self.retries.iter();
        loop {
            match self.post(message).await {
                Ok(()) => return,
                Err(Failure::Transient(e)) => {
                    if let Some(wait) = waits.next() {
                        tracing::debug!(
                            title = message.title,
                            error = e,
                            "Sending a notification failed: trying again"
                        );
                        tokio::time::sleep(*wait).await;
                        continue;
                    }
                    tracing::warn!(
                        title = message.title,
                        error = e,
                        "A notification couldn't be sent: dropped"
                    );
                    return;
                }
                Err(Failure::Refused(e)) => {
                    tracing::warn!(
                        title = message.title,
                        error = e,
                        "The ntfy server refused a notification"
                    );
                    return;
                }
            }
        }
    }

    /// Posts one message.
    pub async fn post(&self, message: &Message) -> Result<(), Failure> {
        let body = serde_json::to_vec(message).map_err(|e| Failure::Refused(e.to_string()))?;
        match tokio::time::timeout(TIMEOUT, self.post_body(body)).await {
            Ok(result) => result,
            Err(_) => Err(Failure::Transient(
                "the ntfy server didn't answer in time".to_owned(),
            )),
        }
    }

    async fn post_body(&self, body: Vec<u8>) -> Result<(), Failure> {
        let e = &self.endpoint;
        let mut request = hyper::Request::post(e.path.as_str())
            .header(header::HOST, e.authority.as_str())
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::USER_AGENT,
                concat!("spindle/", env!("SPINDLE_VERSION")),
            );
        if let Some(token) = &self.token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| Failure::Refused(e.to_string()))?;
        let tcp = tokio::net::TcpStream::connect((e.host.as_str(), e.port))
            .await
            .map_err(|err| Failure::Transient(format!("{}:{}: {err}", e.host, e.port)))?;
        let status = if e.tls {
            let tls = self
                .tls
                .as_ref()
                .ok_or_else(|| Failure::Refused("TLS isn't set up".to_owned()))?;
            let name = rustls::pki_types::ServerName::try_from(e.host.clone())
                .map_err(|err| Failure::Refused(format!("{}: {err}", e.host)))?;
            let stream = tls
                .connect(name, tcp)
                .await
                .map_err(|err| Failure::Transient(format!("TLS with {}: {err}", e.host)))?;
            exchange(stream, request).await?
        } else {
            exchange(tcp, request).await?
        };
        if status.is_success() {
            Ok(())
        } else if status.is_server_error() || status == hyper::StatusCode::TOO_MANY_REQUESTS {
            Err(Failure::Transient(format!(
                "the ntfy server answered {status}"
            )))
        } else {
            Err(Failure::Refused(format!(
                "the ntfy server answered {status}"
            )))
        }
    }
}

/// One HTTP/1.1 request on a connection: the answer's status.
async fn exchange<S>(
    stream: S,
    request: hyper::Request<Full<Bytes>>,
) -> Result<hyper::StatusCode, Failure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let transient = |e: hyper::Error| Failure::Transient(e.to_string());
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(transient)?;
    let connection = tokio::spawn(connection);
    let response = sender.send_request(request).await.map_err(transient);
    connection.abort();
    Ok(response?.status())
}

/// A test message, for `spindle notify-test`.
pub fn test_notification() -> Notification {
    Notification {
        kind: Kind::Error,
        problem: false,
        title: "Spindle: a test notification".to_owned(),
        message: "Notifications reach this topic.".to_owned(),
        tag: "wave",
        target: Target::Overview,
    }
}

/// What a disk's health has to notify, if anything: a status worse than `before` (to a warning or failing), or else
/// values that rose (or fell below a threshold), the events in `rose`. `before` is `None` while the disk's status was
/// never known: that is noted, not notified.
pub fn health_change(
    disk: &str,
    device_id: i64,
    before: Option<Level>,
    now: Level,
    findings: &[Finding],
    rose: &[String],
) -> Option<Notification> {
    let before = before?;
    let worse = now > before && now >= Level::Warning;
    if !worse && rose.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = rose.iter().map(|r| format!("{r}.")).collect();
    if worse {
        for f in findings.iter().filter(|f| f.level >= Level::Warning) {
            let line = match f.key {
                None if f.title == "Couldn't be read" => format!("{}: {}", f.title, f.detail),
                _ => format!("{}.", f.title.trim_end_matches('.')),
            };
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    let more = lines.len().saturating_sub(4);
    lines.truncate(4);
    if more > 0 {
        lines.push(format!("And {more} more."));
    }
    let (title, tag) = match now {
        _ if !worse => (format!("{disk}: values rose"), "chart_with_upwards_trend"),
        Level::Failing => (format!("{disk}: failing"), "rotating_light"),
        _ => (format!("{disk}: warning"), "warning"),
    };
    Some(Notification {
        kind: Kind::Error,
        problem: true,
        title,
        message: lines.join("\n"),
        tag,
        target: Target::Disk(device_id),
    })
}

/// Who started a test or scrub, as a message says it.
fn started_by(origin: &str) -> &'static str {
    match origin {
        "schedule" => "Started by the schedule",
        "manual" => "Started from the UI",
        "drive" | "external" => "Started outside Spindle",
        _ => "Started",
    }
}

/// A self-test that started (`range`: the sectors of a slice of a long pass).
pub fn test_started(
    disk: &str,
    device_id: i64,
    kind: &str,
    origin: &str,
    range: Option<(i64, i64)>,
) -> Notification {
    let message = match range {
        Some((first, last)) => format!("{}, sectors {first}-{last}.", started_by(origin)),
        None => format!("{}.", started_by(origin)),
    };
    Notification {
        kind: Kind::TestStarted,
        problem: false,
        title: format!("{disk}: {} started", crate::app::test_name(kind)),
        message,
        tag: "arrow_forward",
        target: Target::Disk(device_id),
    }
}

/// How a self-test ended.
pub struct TestEnd<'a> {
    pub disk: &'a str,
    pub device_id: i64,
    pub kind: &'a str,
    /// `passed`, `failed`, `aborted`, `unknown`, or `stopped` (at the end of its hours, to go on later).
    pub status: &'a str,
    /// The disk's own words.
    pub message: &'a str,
    /// How long it ran, when that is known.
    pub secs: Option<i64>,
    pub failing_lba: Option<i64>,
    /// More to say: how far its long pass got.
    pub note: Option<&'a str>,
}

/// A self-test that ended. A failed one is a problem.
pub fn test_finished(end: &TestEnd) -> Notification {
    let name = crate::app::test_name(end.kind);
    let (title, tag) = match end.status {
        "passed" => (format!("{name} passed"), "white_check_mark"),
        "failed" => (format!("{name} failed"), "x"),
        "stopped" => (format!("{name} stopped for today"), "pause_button"),
        "aborted" => (format!("{name} aborted"), "stop_button"),
        _ => (format!("{name} ended"), "grey_question"),
    };
    let mut parts = Vec::new();
    if !end.message.trim().is_empty() && end.status != "stopped" {
        parts.push(end.message.trim().trim_end_matches('.').to_owned());
    }
    if let Some(lba) = end.failing_lba {
        parts.push(format!("first error at sector {lba}"));
    }
    if let Some(secs) = end.secs {
        parts.push(format!("after {}", duration(secs)));
    }
    let mut message = parts.join(", ");
    if !message.is_empty() {
        message.push('.');
    }
    if let Some(note) = end.note {
        if !message.is_empty() {
            message.push(' ');
        }
        message.push_str(note);
    }
    Notification {
        kind: Kind::TestFinished,
        problem: end.status == "failed",
        title: format!("{}: {title}", end.disk),
        message,
        tag,
        target: Target::Disk(end.device_id),
    }
}

/// Whether a scrub's change of status (its row's, `None` before it existed) is notified: a new scrub that runs
/// starts, and one running or paused that is over for good finishes. Nothing else is: a scrub taken up again (paused,
/// or taken for ended, and running again), one paused, or one that was over already.
pub fn scrub_change(before: Option<&str>, after: &str) -> Option<Phase> {
    let over = |s: &str| {
        matches!(
            s,
            "finished" | "canceled" | "failed" | "interrupted" | "ended"
        )
    };
    match (before, after) {
        (None, "running") => Some(Phase::Start),
        (None, s) if over(s) => Some(Phase::Finish),
        (Some("running" | "paused"), s) if over(s) => Some(Phase::Finish),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Start,
    Finish,
}

/// A scrub that started: `bytes`, what the filesystem holds.
pub fn scrub_started(fs: &str, filesystem_id: i64, origin: &str, bytes: i64) -> Notification {
    let message = if bytes > 0 {
        format!("{}, {} to read.", started_by(origin), self::bytes(bytes))
    } else {
        format!("{}.", started_by(origin))
    };
    Notification {
        kind: Kind::ScrubStarted,
        problem: false,
        title: format!("Scrub of {fs} started"),
        message,
        tag: "arrow_forward",
        target: Target::Filesystem(filesystem_id),
    }
}

/// How a scrub ended.
pub struct ScrubEnd<'a> {
    pub fs: &'a str,
    pub filesystem_id: i64,
    /// `finished`, `canceled`, `failed`, `interrupted`, or `ended` (run outside Spindle, how isn't known).
    pub status: &'a str,
    pub secs: Option<i64>,
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub errors: &'a ScrubErrors,
    /// Why it failed.
    pub note: Option<&'a str>,
}

/// A scrub that ended. One that found errors, failed or was interrupted is a problem.
pub fn scrub_finished(end: &ScrubEnd) -> Notification {
    let e = end.errors;
    let found = e.total() > 0;
    let (what, tag, problem) = match end.status {
        _ if found && matches!(end.status, "finished" | "ended") => {
            (format!("found {} errors", e.total()), "warning", true)
        }
        "finished" => ("finished: no errors".to_owned(), "white_check_mark", false),
        "canceled" => ("canceled".to_owned(), "stop_button", false),
        "ended" => ("ended".to_owned(), "white_check_mark", false),
        status => (status.to_owned(), "x", true),
    };
    let mut lines = Vec::new();
    let mut read = match (end.bytes_done, end.bytes_total) {
        (0, _) => String::new(),
        (done, total) if total > done && end.status != "finished" => {
            format!("Read {} of {}", bytes(done), bytes(total))
        }
        (done, _) => format!("Read {}", bytes(done)),
    };
    if let Some(secs) = end.secs {
        read = if read.is_empty() {
            format!("After {}", duration(secs))
        } else {
            format!("{read} in {}", duration(secs))
        };
    }
    if !read.is_empty() {
        lines.push(format!("{read}."));
    }
    if found {
        lines.push(format!(
            "{} checksum, {} read, {} verify, {} super errors; {} corrected, {} uncorrectable.",
            e.csum_errors,
            e.read_errors,
            e.verify_errors,
            e.super_errors,
            e.corrected_errors,
            e.uncorrectable_errors
        ));
    }
    if let Some(note) = end.note.map(str::trim).filter(|n| !n.is_empty()) {
        lines.push(note.to_owned());
    }
    Notification {
        kind: Kind::ScrubFinished,
        problem,
        title: format!("Scrub of {} {what}", end.fs),
        message: lines.join("\n"),
        tag,
        target: Target::Filesystem(end.filesystem_id),
    }
}

/// A disk as messages name it: `ST4000VN008-2DR166 (sda)`.
pub fn disk_name(model: &str, name: &str) -> String {
    match (model.trim(), name.trim()) {
        ("", "") => "A disk".to_owned(),
        ("", name) => name.to_owned(),
        (model, "") => model.to_owned(),
        (model, name) => format!("{model} ({name})"),
    }
}

/// A filesystem as messages name it: its label, else the start of its fsid.
pub fn filesystem_name(label: &str, fsid: &str) -> String {
    if label.trim().is_empty() {
        fsid.chars().take(8).collect()
    } else {
        label.trim().to_owned()
    }
}

/// Bytes in decimal units, as the UI writes them: `1.2 TB`.
pub fn bytes(n: i64) -> String {
    const UNITS: [&str; 6] = ["B", "kB", "MB", "GB", "TB", "PB"];
    #[allow(clippy::cast_precision_loss, reason = "for reading")]
    let mut value = n.max(0) as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let digits = usize::from(value < 100.0 && unit != 0);
    format!(
        "{value:.digits$} {}",
        UNITS.get(unit).copied().unwrap_or_default()
    )
}

/// A span of time as people say it: `40 s`, `12 min`, `3 h 20 min`, `2 d 5 h`.
pub fn duration(secs: i64) -> String {
    let secs = secs.max(0);
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{secs} s"),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

#[cfg(test)]
pub mod tests {
    use std::collections::VecDeque;
    use std::convert::Infallible;
    use std::sync::Mutex;

    use http_body_util::BodyExt;
    use hyper::body::Incoming;

    use super::*;

    /// Settings with every notification on, and a link.
    pub fn settings() -> Settings {
        let c = config::Notify {
            url: Some("http://ntfy.invalid".to_owned()),
            link: Some("https://spindle.example.org/".to_owned()),
            ..config::Notify::default()
        };
        Settings::from_config(&c).unwrap().unwrap()
    }

    fn notification(kind: Kind, problem: bool) -> Notification {
        Notification {
            kind,
            problem,
            title: "title".to_owned(),
            message: "message".to_owned(),
            tag: "x",
            target: Target::Disk(3),
        }
    }

    #[test]
    fn settings_from_the_configuration() {
        let off = config::Notify::default();
        assert!(Settings::from_config(&off).unwrap().is_none());
        let with = |url: &str| {
            Settings::from_config(&config::Notify {
                url: Some(url.to_owned()),
                ..config::Notify::default()
            })
        };
        let s = with("https://ntfy.example.org").unwrap().unwrap();
        assert_eq!(
            s.endpoint,
            Endpoint {
                tls: true,
                host: "ntfy.example.org".to_owned(),
                port: 443,
                authority: "ntfy.example.org".to_owned(),
                path: "/".to_owned(),
            }
        );
        let s = with("http://ntfy").unwrap().unwrap();
        assert_eq!((s.endpoint.tls, s.endpoint.port), (false, 80));
        let s = with("http://[2001:db8::1]:8080/ntfy").unwrap().unwrap();
        assert_eq!(s.endpoint.host, "2001:db8::1");
        assert_eq!(s.endpoint.authority, "[2001:db8::1]:8080");
        assert_eq!((s.endpoint.port, s.endpoint.path.as_str()), (8080, "/ntfy"));
        assert!(with("ntfy.example.org").is_err());
        assert!(with("ftp://ntfy.example.org").is_err());
        assert!(with("https://user:pass@ntfy.example.org").is_err());
        assert!(with("  ").unwrap().is_none());

        // The token file is read, and trimmed.
        let dir = std::env::temp_dir().join(format!("spindle-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("token");
        std::fs::write(&file, "tk_secret\n").unwrap();
        let c = config::Notify {
            url: Some("http://ntfy".to_owned()),
            token_file: Some(file.clone()),
            ..config::Notify::default()
        };
        let s = Settings::from_config(&c).unwrap().unwrap();
        assert_eq!(s.token.as_deref(), Some("tk_secret"));
        let both = config::Notify {
            token: Some("tk_other".to_owned()),
            ..c.clone()
        };
        assert!(Settings::from_config(&both).is_err());
        let missing = config::Notify {
            token_file: Some(dir.join("missing")),
            ..c
        };
        assert!(Settings::from_config(&missing).is_err());
    }

    #[test]
    fn which_notifications_are_sent() {
        let all = settings();
        let message = all
            .message(&notification(Kind::TestStarted, false), "host")
            .unwrap();
        assert_eq!(
            message,
            Message {
                topic: "spindle".to_owned(),
                title: "title".to_owned(),
                message: "message".to_owned(),
                priority: 2,
                tags: vec!["x".to_owned(), "host".to_owned()],
                click: Some("https://spindle.example.org/#/disk?id=3".to_owned()),
            }
        );
        let priority = |s: &Settings, kind, problem| {
            s.message(&notification(kind, problem), "")
                .map(|m| m.priority)
        };
        assert_eq!(priority(&all, Kind::Error, false), Some(4));
        assert_eq!(priority(&all, Kind::Recovered, false), Some(3));
        assert_eq!(priority(&all, Kind::ScrubStarted, false), Some(2));
        assert_eq!(priority(&all, Kind::ScrubFinished, false), Some(3));
        assert_eq!(priority(&all, Kind::TestFinished, true), Some(4));

        // Finishes only, without problems: a failed test still goes, as a problem; a test that passed doesn't.
        let mut some = all.clone();
        some.tests = Phases::Start;
        some.scrubs = Phases::Off;
        some.errors = true;
        assert_eq!(priority(&some, Kind::TestStarted, false), Some(2));
        assert_eq!(priority(&some, Kind::TestFinished, false), None);
        assert_eq!(priority(&some, Kind::TestFinished, true), Some(4));
        assert_eq!(priority(&some, Kind::ScrubStarted, false), None);
        assert_eq!(priority(&some, Kind::ScrubFinished, true), Some(4));
        some.errors = false;
        assert_eq!(priority(&some, Kind::Error, false), None);
        assert_eq!(priority(&some, Kind::Recovered, false), None);
        assert_eq!(priority(&some, Kind::ScrubFinished, true), None);
        some.scrubs = Phases::Finish;
        assert_eq!(priority(&some, Kind::ScrubFinished, true), Some(3));

        // Without a link, a message opens nothing.
        let mut plain = all;
        plain.link = None;
        let message = plain
            .message(&notification(Kind::Error, false), "")
            .unwrap();
        assert_eq!(message.click, None);
        assert_eq!(message.tags, ["x"]);
    }

    #[test]
    fn health_changes() {
        let finding = |level, title: &str, detail: &str| Finding {
            level,
            key: None,
            title: title.to_owned(),
            detail: detail.to_owned(),
            since: None,
        };
        let unreadable = [finding(
            Level::Warning,
            "Couldn't be read",
            "smartctl failed",
        )];
        let change = |before, now, findings: &[Finding], rose: &[&str]| {
            let rose: Vec<String> = rose.iter().map(|r| (*r).to_owned()).collect();
            health_change("MODEL (sda)", 3, before, now, findings, &rose)
        };
        // First known: noted, not notified, whatever it is.
        assert_eq!(change(None, Level::Failing, &unreadable, &["x rose"]), None);
        // Worse, to a warning or failing.
        let n = change(Some(Level::Ok), Level::Warning, &unreadable, &[]).unwrap();
        assert_eq!(n.title, "MODEL (sda): warning");
        assert_eq!(n.message, "Couldn't be read: smartctl failed");
        assert_eq!(
            (n.kind, n.problem, n.target),
            (Kind::Error, true, Target::Disk(3))
        );
        let failing = [
            finding(Level::Failing, "The disk's own health check fails", "…"),
            finding(Level::Notice, "Not scrubbed for 400 days", "…"),
        ];
        let n = change(Some(Level::Warning), Level::Failing, &failing, &[]).unwrap();
        assert_eq!(n.title, "MODEL (sda): failing");
        assert_eq!(n.message, "The disk's own health check fails.");
        // Only a little worse (a notice), the same, or better: nothing.
        assert_eq!(change(Some(Level::Ok), Level::Notice, &[], &[]), None);
        assert_eq!(
            change(Some(Level::Warning), Level::Warning, &unreadable, &[]),
            None
        );
        assert_eq!(change(Some(Level::Failing), Level::Ok, &[], &[]), None);
        // A rise on a disk that is in a warning already, and one that makes it one.
        let rise = "Reallocated sectors rose from 0 to 8";
        let n = change(Some(Level::Warning), Level::Warning, &[], &[rise]).unwrap();
        assert_eq!(n.title, "MODEL (sda): values rose");
        assert_eq!(n.message, "Reallocated sectors rose from 0 to 8.");
        let found = [finding(
            Level::Warning,
            "Reallocated sectors rose from 0 to 8",
            "",
        )];
        let n = change(Some(Level::Ok), Level::Warning, &found, &[rise]).unwrap();
        assert_eq!(n.title, "MODEL (sda): warning");
        assert_eq!(n.message, "Reallocated sectors rose from 0 to 8.");
    }

    #[test]
    fn self_test_messages() {
        let started = test_started("MODEL (sda)", 3, "selective", "schedule", Some((100, 199)));
        assert_eq!(
            started.title,
            "MODEL (sda): Extended self-test segment started"
        );
        assert_eq!(started.message, "Started by the schedule, sectors 100-199.");
        assert_eq!(started.target, Target::Disk(3));
        let end = TestEnd {
            disk: "MODEL (sda)",
            device_id: 3,
            kind: "short",
            status: "passed",
            message: "Completed without error",
            secs: Some(125),
            failing_lba: None,
            note: None,
        };
        let passed = test_finished(&end);
        assert_eq!(passed.title, "MODEL (sda): Short self-test passed");
        assert_eq!(passed.message, "Completed without error, after 2 min.");
        assert!(!passed.problem);
        let failed = test_finished(&TestEnd {
            kind: "long",
            status: "failed",
            message: "Completed: read failure",
            failing_lba: Some(4242),
            secs: None,
            note: Some("Run outside Spindle."),
            ..end
        });
        assert_eq!(failed.title, "MODEL (sda): Extended self-test failed");
        assert_eq!(
            failed.message,
            "Completed: read failure, first error at sector 4242. Run outside Spindle."
        );
        assert!(failed.problem);
        let stopped = test_finished(&TestEnd {
            kind: "selective",
            status: "stopped",
            message: "Aborted by host",
            secs: Some(3600),
            ..end
        });
        assert_eq!(
            stopped.title,
            "MODEL (sda): Extended self-test segment stopped for today"
        );
        assert_eq!(stopped.message, "after 1 h.");
    }

    #[test]
    fn which_scrub_changes_are_notified() {
        // New: started, or found running.
        assert_eq!(scrub_change(None, "running"), Some(Phase::Start));
        // Failed at once.
        assert_eq!(scrub_change(None, "failed"), Some(Phase::Finish));
        // Over for good.
        for status in ["finished", "canceled", "failed", "interrupted", "ended"] {
            assert_eq!(scrub_change(Some("running"), status), Some(Phase::Finish));
        }
        assert_eq!(
            scrub_change(Some("paused"), "canceled"),
            Some(Phase::Finish)
        );
        assert_eq!(
            scrub_change(Some("paused"), "interrupted"),
            Some(Phase::Finish)
        );
        // Paused at the end of its hours (or stopped unfinished, to be resumed), resumed, taken up again after a
        // restart, or over already: nothing.
        assert_eq!(scrub_change(Some("running"), "paused"), None);
        assert_eq!(scrub_change(Some("paused"), "running"), None);
        assert_eq!(scrub_change(Some("running"), "running"), None);
        assert_eq!(scrub_change(Some("failed"), "running"), None);
        assert_eq!(scrub_change(Some("finished"), "finished"), None);
        assert_eq!(scrub_change(Some("canceled"), "canceled"), None);
    }

    #[test]
    fn scrub_messages() {
        let started = scrub_started("archive", 2, "schedule", 1_500_000_000_000);
        assert_eq!(started.title, "Scrub of archive started");
        assert_eq!(started.message, "Started by the schedule, 1.5 TB to read.");
        assert_eq!(started.target, Target::Filesystem(2));
        let none = ScrubErrors::default();
        let end = ScrubEnd {
            fs: "archive",
            filesystem_id: 2,
            status: "finished",
            secs: Some(3 * 3600 + 20 * 60),
            bytes_done: 1_500_000_000_000,
            bytes_total: 1_500_000_000_000,
            errors: &none,
            note: None,
        };
        let ok = scrub_finished(&end);
        assert_eq!(ok.title, "Scrub of archive finished: no errors");
        assert_eq!(ok.message, "Read 1.5 TB in 3 h 20 min.");
        assert!(!ok.problem);
        let errors = ScrubErrors {
            csum_errors: 3,
            read_errors: 2,
            corrected_errors: 4,
            uncorrectable_errors: 1,
            ..ScrubErrors::default()
        };
        let bad = scrub_finished(&ScrubEnd {
            errors: &errors,
            ..end
        });
        assert_eq!(bad.title, "Scrub of archive found 5 errors");
        assert_eq!(
            bad.message,
            "Read 1.5 TB in 3 h 20 min.\n3 checksum, 2 read, 0 verify, 0 super errors; 4 corrected, 1 uncorrectable."
        );
        assert!(bad.problem);
        let canceled = scrub_finished(&ScrubEnd {
            status: "canceled",
            bytes_done: 500_000_000_000,
            ..end
        });
        assert_eq!(canceled.title, "Scrub of archive canceled");
        assert_eq!(canceled.message, "Read 500 GB of 1.5 TB in 3 h 20 min.");
        assert!(!canceled.problem);
        let failed = scrub_finished(&ScrubEnd {
            status: "failed",
            bytes_done: 0,
            secs: Some(2),
            note: Some("ERROR: scrubbing failed: Read-only file system"),
            ..end
        });
        assert_eq!(failed.title, "Scrub of archive failed");
        assert_eq!(
            failed.message,
            "After 2 s.\nERROR: scrubbing failed: Read-only file system"
        );
        assert!(failed.problem);
    }

    #[test]
    fn names_and_sizes() {
        assert_eq!(disk_name("ST4000VN008", "sda"), "ST4000VN008 (sda)");
        assert_eq!(disk_name("", "sda"), "sda");
        assert_eq!(
            filesystem_name("", "00000000-0000-4000-8000-000000000001"),
            "00000000"
        );
        assert_eq!(filesystem_name("archive", "x"), "archive");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_234_000_000_000), "1.2 TB");
        assert_eq!(bytes(456_000_000_000), "456 GB");
        assert_eq!(duration(40), "40 s");
        assert_eq!(duration(720), "12 min");
        assert_eq!(duration(3 * 3600 + 20 * 60), "3 h 20 min");
        assert_eq!(duration(2 * 86400 + 5 * 3600 + 7), "2 d 5 h");
    }

    /// A request the test server got.
    struct Got {
        method: hyper::Method,
        path: String,
        headers: hyper::HeaderMap,
        body: serde_json::Value,
    }

    /// An HTTP server that answers with `statuses` in turn (then 200), and hands over what it got.
    async fn server(statuses: Vec<u16>) -> (String, mpsc::UnboundedReceiver<Got>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let statuses = Arc::new(Mutex::new(VecDeque::from(statuses)));
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (tx, statuses) = (tx.clone(), Arc::clone(&statuses));
                let service =
                    hyper::service::service_fn(move |request: hyper::Request<Incoming>| {
                        let (tx, statuses) = (tx.clone(), Arc::clone(&statuses));
                        async move {
                            let (parts, body) = request.into_parts();
                            let body = body.collect().await.unwrap().to_bytes();
                            tx.send(Got {
                                method: parts.method,
                                path: parts.uri.path().to_owned(),
                                headers: parts.headers,
                                body: serde_json::from_slice(&body).unwrap(),
                            })
                            .unwrap();
                            let status = statuses.lock().unwrap().pop_front().unwrap_or(200);
                            let response = hyper::Response::builder()
                                .status(status)
                                .body(Full::new(Bytes::new()))
                                .unwrap();
                            Ok::<_, Infallible>(response)
                        }
                    });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service),
                );
            }
        });
        (format!("http://{address}/ntfy"), rx)
    }

    fn client(url: &str, token: Option<&str>) -> Client {
        let c = config::Notify {
            url: Some(url.to_owned()),
            token: token.map(str::to_owned),
            ..config::Notify::default()
        };
        Client::new(
            &Settings::from_config(&c).unwrap().unwrap(),
            vec![Duration::from_millis(10); 2],
        )
    }

    #[tokio::test]
    async fn posts_ntfy_json_and_tries_again() {
        let (url, mut got) = server(vec![503]).await;
        let message = settings()
            .message(&notification(Kind::ScrubFinished, true), "host")
            .unwrap();
        client(&url, Some("tk_secret")).deliver(&message).await;
        // Refused for now, then sent.
        for _ in 0..2 {
            let request = got.recv().await.unwrap();
            assert_eq!(request.method, hyper::Method::POST);
            assert_eq!(request.path, "/ntfy");
            assert_eq!(request.headers[header::AUTHORIZATION], "Bearer tk_secret");
            assert_eq!(request.headers[header::CONTENT_TYPE], "application/json");
            assert_eq!(
                request.body,
                serde_json::json!({
                    "topic": "spindle",
                    "title": "title",
                    "message": "message",
                    "priority": 4,
                    "tags": ["x", "host"],
                    "click": "https://spindle.example.org/#/disk?id=3",
                })
            );
        }
        assert!(got.try_recv().is_err());

        // Refused for good (a wrong token): not tried again. Without a token, no Authorization.
        let (url, mut got) = server(vec![403, 403]).await;
        let client = client(&url, None);
        assert!(matches!(
            client.post(&message).await,
            Err(Failure::Refused(_))
        ));
        client.deliver(&message).await;
        for _ in 0..2 {
            let request = got.recv().await.unwrap();
            assert!(!request.headers.contains_key(header::AUTHORIZATION));
        }
        assert!(got.try_recv().is_err());

        // Unreachable: given up after the retries.
        let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", gone.local_addr().unwrap());
        drop(gone);
        let client = super::tests::client(&url, None);
        assert!(matches!(
            client.post(&message).await,
            Err(Failure::Transient(_))
        ));
        client.deliver(&message).await;
    }

    #[tokio::test]
    async fn https_is_set_up() {
        let c = config::Notify {
            url: Some("https://ntfy.example.org".to_owned()),
            ..config::Notify::default()
        };
        let client = Client::new(&Settings::from_config(&c).unwrap().unwrap(), Vec::new());
        assert!(client.tls.is_some());
    }

    #[tokio::test]
    async fn a_notifier_queues_what_its_settings_want() {
        let mut s = settings();
        s.tests = Phases::Finish;
        let (notifier, mut messages) = Notifier::channel(s, "host");
        notifier.send(&notification(Kind::TestStarted, false));
        notifier.send(&notification(Kind::TestFinished, false));
        assert_eq!(messages.recv().await.unwrap().priority, 3);
        assert!(messages.try_recv().is_err());
        // Off: nothing, and no panic.
        Notifier::default().send(&notification(Kind::Error, false));
    }
}
