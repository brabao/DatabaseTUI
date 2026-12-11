//! The part of `docker inspect`'s JSON the module reads. Every field is
//! optional or defaulted: Podman and older Docker versions leave some out
//! or write `null`.

use std::collections::HashMap;

use serde::Deserialize;

/// One container of `docker inspect`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Container {
    /// Its id.
    pub id: String,
    /// Its name, with Docker's leading `/`.
    pub name: String,
    /// What it was created from.
    pub config: Config,
    /// Whether it runs.
    pub state: State,
    /// The ports published while it runs.
    pub network_settings: NetworkSettings,
    /// The ports it publishes when it starts.
    pub host_config: HostConfig,
}

/// `Config` of a container.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Config {
    /// The image, as given (`postgres:16`).
    pub image: String,
    /// `NAME=value` entries.
    pub env: Option<Vec<String>>,
    /// Labels (Compose writes its own).
    pub labels: Option<HashMap<String, String>>,
    /// `5432/tcp` and the like.
    pub exposed_ports: Option<HashMap<String, serde_json::Value>>,
}

/// `State` of a container.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct State {
    /// Whether it runs.
    pub running: bool,
}

/// Port bindings per container port (`5432/tcp`); `null` for a port that is
/// exposed but not published.
pub type Ports = HashMap<String, Option<Vec<Binding>>>;

/// `NetworkSettings` of a container.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct NetworkSettings {
    /// The bindings in effect (empty while stopped).
    pub ports: Option<Ports>,
}

/// `HostConfig` of a container.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct HostConfig {
    /// The bindings asked for; an empty `HostPort` is a random port.
    pub port_bindings: Option<Ports>,
}

/// One published port.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Binding {
    /// The host address (`0.0.0.0`, `::`, empty or a specific one).
    pub host_ip: String,
    /// The host port; empty for a random one not chosen yet.
    pub host_port: String,
}

/// Reads `docker inspect`'s output.
pub fn parse(bytes: &[u8]) -> Result<Vec<Container>, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("docker inspect: {e}"))
}

/// Compose's project label.
pub const PROJECT: &str = "com.docker.compose.project";
/// Compose's service label.
pub const SERVICE: &str = "com.docker.compose.service";
/// Compose's replica number label.
pub const NUMBER: &str = "com.docker.compose.container-number";

impl Container {
    /// The name without Docker's leading `/`.
    pub fn name(&self) -> &str {
        self.name.trim_start_matches('/')
    }

    /// The value of variable `key`; `None` when unset or empty.
    pub fn env(&self, key: &str) -> Option<&str> {
        self.config.env.as_ref()?.iter().find_map(|e| {
            let (k, v) = e.split_once('=')?;
            (k == key && !v.is_empty()).then_some(v)
        })
    }

    /// Whether a variable starting with `prefix` is set.
    pub fn has_env_prefix(&self, prefix: &str) -> bool {
        self.config
            .env
            .as_ref()
            .is_some_and(|env| env.iter().any(|e| e.starts_with(prefix)))
    }

    /// The value of label `key`; `None` when unset or empty.
    pub fn label(&self, key: &str) -> Option<&str> {
        self.config
            .labels
            .as_ref()?
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    /// Its Compose project and service, when Compose made it.
    pub fn compose(&self) -> Option<(&str, &str)> {
        Some((self.label(PROJECT)?, self.label(SERVICE)?))
    }

    /// Its Compose replica number (`u32::MAX` when unknown).
    pub fn number(&self) -> u32 {
        self.label(NUMBER)
            .and_then(|n| n.parse().ok())
            .unwrap_or(u32::MAX)
    }

    /// Whether it exposes TCP port `port`.
    pub fn exposes(&self, port: u16) -> bool {
        self.config
            .exposed_ports
            .as_ref()
            .is_some_and(|p| p.contains_key(&format!("{port}/tcp")))
    }

    /// The TCP ports it exposes, ascending.
    pub fn exposed_tcp(&self) -> Vec<u16> {
        let mut out: Vec<u16> = self
            .config
            .exposed_ports
            .iter()
            .flatten()
            .filter_map(|(k, _)| k.strip_suffix("/tcp")?.parse().ok())
            .collect();
        out.sort_unstable();
        out
    }

    /// The binding of container port `port` in effect (while it runs);
    /// IPv4 first.
    pub fn published(&self, port: u16) -> Option<&Binding> {
        pick(self.network_settings.ports.as_ref()?, port)
    }

    /// The binding asked for container port `port` (what a start
    /// publishes); its `HostPort` may be empty (random).
    pub fn configured(&self, port: u16) -> Option<&Binding> {
        pick(self.host_config.port_bindings.as_ref()?, port)
    }
}

/// The binding of `port` in `ports`, IPv4 first.
fn pick(ports: &Ports, port: u16) -> Option<&Binding> {
    let list = ports.get(&format!("{port}/tcp"))?.as_ref()?;
    list.iter()
        .find(|b| !b.host_ip.contains(':'))
        .or_else(|| list.first())
}

impl Binding {
    /// The host port, when chosen.
    pub fn port(&self) -> Option<u16> {
        self.host_port.parse().ok().filter(|p| *p > 0)
    }

    /// The specific host address; `None` for every address (`0.0.0.0`,
    /// `::`, empty).
    pub fn specific_ip(&self) -> Option<&str> {
        match self.host_ip.as_str() {
            "" | "0.0.0.0" | "::" => None,
            ip => Some(ip),
        }
    }
}
