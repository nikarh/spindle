//! The host agent, over its Varlink socket: every call on a blocking thread, and why the agent can't be reached when
//! it can't, for the UI.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use spindle_varlink::agent::{self as varlink, Client, Error};

use crate::api::{AgentProblem, AgentProblemKind, AgentStatus};
use crate::db::now;

pub use spindle_varlink::agent::{Filesystem, Inventory, Power, ScrubFile, ScrubState, TestKind};

pub struct Agent {
    client: Client,
    /// Why the last call didn't reach the agent, and since when; `None` when it answered.
    problem: Mutex<Option<(AgentProblem, i64)>>,
    /// The agent's version, as it last said it.
    version: Mutex<Option<String>>,
}

/// What a call's failure means: the agent's own refusal (it works), or that it can't be reached.
#[derive(Debug)]
pub enum CallError {
    /// The agent answered with an error.
    Refused(varlink::AgentError),
    /// The agent can't be reached, or answered nonsense.
    Unreachable(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(e) => write!(f, "{e}"),
            Self::Unreachable(e) => write!(f, "the agent can't be reached: {e}"),
        }
    }
}

impl From<CallError> for String {
    fn from(e: CallError) -> Self {
        e.to_string()
    }
}

/// What a failed call to the agent's socket means, and what to check.
fn classify(e: &Error, socket: &Path) -> AgentProblem {
    let socket = socket.display();
    let (kind, hint) = match e {
        Error::Io(e) => match e.kind() {
            io::ErrorKind::NotFound => (
                AgentProblemKind::NotFound,
                format!(
                    "There is no socket at {socket}. Is spindle-agent running on the host? In a container, is the \
                     socket's directory mounted (the directory, not the socket)?"
                ),
            ),
            io::ErrorKind::PermissionDenied => (
                AgentProblemKind::PermissionDenied,
                format!(
                    "Spindle may not use {socket}. Is the container in the socket's group (group_add with the gid of \
                     spindle on the host: getent group spindle)?"
                ),
            ),
            io::ErrorKind::ConnectionRefused => (
                AgentProblemKind::Refused,
                format!(
                    "{socket} exists, but nothing accepts connections on it: the agent has stopped, or is starting. \
                     Check that it runs (systemctl status spindle-agent) and what its log says."
                ),
            ),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::UnexpectedEof => (
                AgentProblemKind::NoAnswer,
                "The agent accepted the call but didn't answer. Check its log.".to_owned(),
            ),
            _ => (
                AgentProblemKind::Other,
                format!("Spindle can't call the agent on {socket}. Is `agent` its socket?"),
            ),
        },
        Error::Protocol(_) | Error::Remote { .. } | Error::Agent(_) => (
            AgentProblemKind::Other,
            "The agent answered something Spindle doesn't understand: are both the same version?"
                .to_owned(),
        ),
    };
    AgentProblem {
        kind,
        error: e.to_string(),
        hint,
    }
}

impl Agent {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            client: Client::new(socket),
            problem: Mutex::new(None),
            version: Mutex::new(None),
        }
    }

    fn problem(&self) -> std::sync::MutexGuard<'_, Option<(AgentProblem, i64)>> {
        self.problem
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn status(&self) -> AgentStatus {
        let problem = self.problem().clone();
        AgentStatus {
            socket: self.client.socket.display().to_string(),
            since: problem.as_ref().map(|(_, since)| *since),
            problem: problem.map(|(p, _)| p),
            version: self
                .version
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    }

    pub fn reachable(&self) -> bool {
        self.problem().is_none()
    }

    async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Client) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, CallError> {
        let client = self.client.clone();
        let result = tokio::task::spawn_blocking(move || f(&client))
            .await
            .map_err(|e| CallError::Unreachable(e.to_string()))?;
        match result {
            Ok(value) => {
                if self.problem().take().is_some() {
                    tracing::info!(socket = %self.client.socket.display(), "The agent answers again");
                }
                Ok(value)
            }
            Err(Error::Agent(e)) => {
                self.problem().take();
                Err(CallError::Refused(e))
            }
            Err(e) => {
                let problem = classify(&e, &self.client.socket);
                let mut slot = self.problem();
                if slot.as_ref().is_none_or(|(p, _)| p.kind != problem.kind) {
                    tracing::warn!(error = %e, socket = %self.client.socket.display(), "The agent can't be reached");
                    *slot = Some((problem, now()));
                }
                Err(CallError::Unreachable(e.to_string()))
            }
        }
    }

    /// Asks the agent its version (every agent answers it), for the UI to compare with the server's.
    pub async fn read_version(&self) {
        if let Ok(info) = self.call(varlink::Client::info).await {
            let mut slot = self
                .version
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.as_deref() != Some(info.version.as_str()) {
                tracing::info!(version = info.version, "The agent's version");
                *slot = Some(info.version);
            }
        }
    }

    pub async fn inventory(&self) -> Result<Inventory, CallError> {
        self.call(Client::inventory).await
    }

    pub async fn read_smart(&self, disk: &str, wake: bool) -> Result<String, CallError> {
        let disk = disk.to_owned();
        self.call(move |c| c.read_smart(&disk, wake)).await
    }

    pub async fn read_progress(&self, disk: &str) -> Result<String, CallError> {
        let disk = disk.to_owned();
        self.call(move |c| c.read_progress(&disk)).await
    }

    /// Whether each rotational disk spins, by kernel name. `None` from an agent from before the call.
    pub async fn power_states(
        &self,
    ) -> Result<Option<std::collections::BTreeMap<String, Power>>, CallError> {
        self.call(Client::power_states).await
    }

    pub async fn start_test(
        &self,
        disk: &str,
        kind: TestKind,
        range: Option<(i64, i64)>,
    ) -> Result<String, CallError> {
        let disk = disk.to_owned();
        self.call(move |c| c.start_test(&disk, kind, range)).await
    }

    pub async fn abort_test(&self, disk: &str) -> Result<String, CallError> {
        let disk = disk.to_owned();
        self.call(move |c| c.abort_test(&disk)).await
    }

    pub async fn start_scrub(&self, fsid: &str, resume: bool) -> Result<(), CallError> {
        let fsid = fsid.to_owned();
        self.call(move |c| c.start_scrub(&fsid, resume)).await
    }

    pub async fn cancel_scrub(&self, fsid: &str) -> Result<(), CallError> {
        let fsid = fsid.to_owned();
        self.call(move |c| c.cancel_scrub(&fsid)).await
    }

    pub async fn scrub_status(&self, fsid: &str) -> Result<ScrubState, CallError> {
        let fsid = fsid.to_owned();
        self.call(move |c| c.scrub_status(&fsid)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_connect_errors() {
        let socket = Path::new("/run/spindle/agent.sock");
        let of = |kind: io::ErrorKind| classify(&Error::Io(io::Error::from(kind)), socket).kind;
        assert_eq!(of(io::ErrorKind::NotFound), AgentProblemKind::NotFound);
        assert_eq!(
            of(io::ErrorKind::PermissionDenied),
            AgentProblemKind::PermissionDenied
        );
        assert_eq!(
            of(io::ErrorKind::ConnectionRefused),
            AgentProblemKind::Refused
        );
        assert_eq!(of(io::ErrorKind::WouldBlock), AgentProblemKind::NoAnswer);
        assert_eq!(of(io::ErrorKind::Other), AgentProblemKind::Other);
    }

    #[tokio::test]
    async fn a_missing_socket_is_a_problem_until_it_answers() {
        let agent = Agent::new(PathBuf::from("/nonexistent/spindle-test/agent.sock"));
        assert!(agent.reachable());
        assert!(matches!(
            agent.inventory().await,
            Err(CallError::Unreachable(_))
        ));
        let status = agent.status();
        assert_eq!(
            status.problem.map(|p| p.kind),
            Some(AgentProblemKind::NotFound)
        );
        assert!(status.since.is_some());
    }
}
