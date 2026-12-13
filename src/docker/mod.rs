//! Database containers of the local Docker (design
//! `2026-12-11-conexoes-docker-design.md`): the form lists them
//! ([`discover`]) and a Docker-linked connection looks up its published
//! port again at each connect ([`resolve`]). Docker is only reached
//! through its command (`docker`, or `DATABASETUI_DOCKER`), so Docker
//! Desktop, OrbStack, Colima, contexts and Podman all work alike.

mod cli;
pub mod detect;
pub mod inspect;

use std::future::Future;
use std::time::Duration;

pub use cli::{Runner, SystemRunner, Unavailable};
pub use detect::candidate;

use crate::config::connections::{DockerLink, DockerTarget};
use crate::db::types::DriverKind;
use crate::secrets::Secret;

/// How long a discovery, or a resolution, may take.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// A database container, as the form lists it.
#[derive(Debug)]
pub struct Candidate {
    /// Its engine.
    pub kind: DriverKind,
    /// "project · service", or its name.
    pub label: String,
    /// The connection name the form suggests ("project-service").
    pub suggested_name: String,
    /// Its image, as given.
    pub image: String,
    /// Whether it runs.
    pub running: bool,
    /// The host its port is published on (`127.0.0.1` for every address).
    pub host: String,
    /// Its published port, when known.
    pub port: Option<u16>,
    /// Whether the form may pick it: it publishes its port (or will, once
    /// started).
    pub selectable: bool,
    /// The user its variables give.
    pub user: Option<String>,
    /// The variable the user came from; `None` for a default.
    pub user_from: Option<&'static str>,
    /// The password its variables give.
    pub password: Option<Secret>,
    /// The variable the password came from.
    pub password_from: Option<&'static str>,
    /// The database its variables give.
    pub database: Option<String>,
    /// The variable the database came from; `None` for a default.
    pub database_from: Option<&'static str>,
    /// The MongoDB authentication database its credentials belong to.
    pub auth_source: Option<String>,
    /// The link a connection to it saves.
    pub link: DockerLink,
}

impl Clone for Candidate {
    fn clone(&self) -> Self {
        Candidate {
            kind: self.kind,
            label: self.label.clone(),
            suggested_name: self.suggested_name.clone(),
            image: self.image.clone(),
            running: self.running,
            host: self.host.clone(),
            port: self.port,
            selectable: self.selectable,
            user: self.user.clone(),
            user_from: self.user_from,
            // An explicit copy: `Secret` has no `Clone` on purpose.
            password: self
                .password
                .as_ref()
                .map(|s| Secret::new(s.expose().to_owned())),
            password_from: self.password_from,
            database: self.database.clone(),
            database_from: self.database_from,
            auth_source: self.auth_source.clone(),
            link: self.link.clone(),
        }
    }
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.label == other.label
            && self.suggested_name == other.suggested_name
            && self.image == other.image
            && self.running == other.running
            && self.host == other.host
            && self.port == other.port
            && self.selectable == other.selectable
            && self.user == other.user
            && self.user_from == other.user_from
            && self.password.as_ref().map(Secret::expose)
                == other.password.as_ref().map(Secret::expose)
            && self.password_from == other.password_from
            && self.database == other.database
            && self.database_from == other.database_from
            && self.auth_source == other.auth_source
            && self.link == other.link
    }
}

impl Eq for Candidate {}

/// Sorts candidates as the form lists them: running first, then by label.
pub fn sort(list: &mut [Candidate]) {
    list.sort_by(|a, b| b.running.cmp(&a.running).then(a.label.cmp(&b.label)));
}

/// Runs `f` within [`TIMEOUT`]; running out is Docker being unavailable.
async fn timed<T>(f: impl Future<Output = Result<T, Unavailable>>) -> Result<T, Unavailable> {
    tokio::time::timeout(TIMEOUT, f)
        .await
        .unwrap_or_else(|_| Err(Unavailable("docker did not answer in time".into())))
}

/// The ids `docker ps -a -q` (with `filters`) prints.
async fn ids(r: &dyn Runner, filters: &[String]) -> Result<Vec<String>, Unavailable> {
    let mut args: Vec<String> = ["ps", "-a", "-q"].map(String::from).to_vec();
    for f in filters {
        args.push("--filter".into());
        args.push(f.clone());
    }
    let out = r.run(&args).await?;
    Ok(String::from_utf8_lossy(&out)
        .split_whitespace()
        .map(str::to_owned)
        .collect())
}

/// `docker inspect` of `ids` (not empty).
async fn inspect_ids(
    r: &dyn Runner,
    ids: Vec<String>,
) -> Result<Vec<inspect::Container>, Unavailable> {
    let mut args = vec!["inspect".to_string()];
    args.extend(ids);
    let out = r.run(&args).await?;
    inspect::parse(&out).map_err(Unavailable)
}

/// The database containers of the local Docker, sorted ([`sort`]); `Err`
/// when Docker is not there, not running or too slow.
pub async fn discover(r: &dyn Runner) -> Result<Vec<Candidate>, Unavailable> {
    timed(async {
        let ids = ids(r, &[]).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut list: Vec<Candidate> = inspect_ids(r, ids)
            .await?
            .iter()
            .filter_map(candidate)
            .collect();
        sort(&mut list);
        Ok(list)
    })
    .await
}

/// Where a Docker-linked connection connects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// The container publishes its port here.
    At {
        /// The host.
        host: String,
        /// The port.
        port: u16,
    },
    /// Docker could not be asked (why): the saved host and port apply.
    Unavailable(String),
}

/// Why a Docker-linked connection cannot connect. Each holds the
/// container's [`DockerLink::label`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// No such container (Compose service down, container removed).
    NotFound(String),
    /// The container is stopped.
    NotRunning(String),
    /// The container runs but does not publish the database's port.
    NotPublished(String, u16),
}

/// Where the container of `link` publishes the database's port now. A
/// binding on every address keeps `saved_host` (a remote daemon's host
/// the user typed), or `127.0.0.1` when it is empty.
pub async fn resolve(
    r: &dyn Runner,
    link: &DockerLink,
    kind: DriverKind,
    saved_host: &str,
) -> Result<Resolved, LinkError> {
    let label = link.label();
    let found = timed(async {
        let filters = match &link.target {
            DockerTarget::Compose { project, service } => vec![
                format!("label={}={project}", inspect::PROJECT),
                format!("label={}={service}", inspect::SERVICE),
            ],
            DockerTarget::Container { container } => vec![format!("name=^/{container}$")],
        };
        let ids = ids(r, &filters).await?;
        if ids.is_empty() {
            return Ok(None);
        }
        let mut all = inspect_ids(r, ids).await?;
        // Scaled services: a running replica, the lowest number first.
        all.sort_by_key(|c| (!c.state.running, c.number()));
        Ok(all.into_iter().next())
    })
    .await;
    let container = match found {
        Err(Unavailable(why)) => return Ok(Resolved::Unavailable(why)),
        Ok(None) => return Err(LinkError::NotFound(label)),
        Ok(Some(c)) => c,
    };
    if !container.state.running {
        return Err(LinkError::NotRunning(label));
    }
    let port_in = link.port_in(kind);
    let Some((binding, port)) = container
        .published(port_in)
        .and_then(|b| b.port().map(|p| (b, p)))
    else {
        return Err(LinkError::NotPublished(label, port_in));
    };
    let host = match binding.specific_ip() {
        Some(ip) => ip.to_string(),
        None if saved_host.trim().is_empty() => "127.0.0.1".to_string(),
        None => saved_host.trim().to_string(),
    };
    Ok(Resolved::At { host, port })
}

#[cfg(test)]
mod tests;
