//! The models installed in an Ollama server.

use std::time::Duration;

use serde_json::{json, Value};

use super::http::{build_client, transport_error, ClientOptions};
use super::types::ProviderError;
use crate::config::settings::is_loopback;

/// How long the server may take to answer: it is asked about files it has.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A model of an Ollama server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModel {
    /// Its name, as the server takes it.
    pub name: String,
    /// Whether it can call tools, which the agent works through.
    pub tools: bool,
    /// Whether it runs elsewhere: the server passes the questions on.
    pub cloud: bool,
}

/// Asks the server at `base_url` for its models, in its order (the last
/// changed first).
pub async fn fetch(base_url: &str) -> Result<Vec<LocalModel>, ProviderError> {
    let options = ClientOptions {
        https_only: false,
        direct: is_loopback(base_url),
        read_timeout: TIMEOUT,
    };
    let client = tokio::task::spawn_blocking(move || build_client(options))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
        .map_err(ProviderError::Network)?;
    let ask = |req: reqwest::RequestBuilder| async {
        let resp = req.timeout(TIMEOUT).send().await.map_err(|e| {
            if e.is_connect() {
                ProviderError::NotRunning(base_url.to_string())
            } else {
                transport_error(&e)
            }
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ProviderError::BadRequest(status.to_string()));
        }
        let body = resp.bytes().await.map_err(|e| transport_error(&e))?;
        serde_json::from_slice::<Value>(&body)
            .map_err(|e| ProviderError::Protocol(format!("invalid model list: {e}")))
    };
    let tags = ask(client.get(format!("{base_url}/api/tags"))).await?;
    let models = tags["models"]
        .as_array()
        .ok_or_else(|| ProviderError::Protocol("invalid model list".into()))?;
    let mut found = Vec::new();
    for m in models {
        let Some(name) = m["name"].as_str() else {
            continue;
        };
        if name.chars().any(char::is_control) {
            continue;
        }
        let tools = match can_call_tools(m) {
            Some(known) => known,
            // Older servers only say it model by model.
            None => {
                let show = client
                    .post(format!("{base_url}/api/show"))
                    .body(json!({"model": name}).to_string());
                ask(show)
                    .await
                    .is_ok_and(|v| can_call_tools(&v) == Some(true))
            }
        };
        let remote = |key: &str| m[key].as_str().is_some_and(|v| !v.is_empty());
        found.push(LocalModel {
            name: name.to_string(),
            tools,
            cloud: remote("remote_host") || remote("remote_model"),
        });
    }
    Ok(found)
}

/// Whether the model described by `v` can call tools; `None`: not told.
fn can_call_tools(v: &Value) -> Option<bool> {
    let all = v["capabilities"].as_array()?;
    Some(all.iter().any(|c| c == "tools"))
}
