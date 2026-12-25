//! The provider abstraction: one request/reply exchange with a language
//! model API, streaming fragments as they arrive.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;

use super::http::HttpProvider;
use super::ollama;
use super::openrouter::{self, ModelInfo};
use super::types::{Delta, ProviderError, Reply, ToolSpec, Turn};
use crate::config::settings::ProviderSettings;
use crate::secrets::Secret;

/// What is sent to the model: nothing secret lives here.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// The system prompt.
    pub system: String,
    /// The tools the model may call.
    pub tools: Vec<ToolSpec>,
    /// The conversation so far (append-only).
    pub turns: Vec<Turn>,
}

/// A language model API.
#[async_trait]
pub trait Provider: Send + Sync {
    /// A short human-readable name (provider and model) for the UI.
    fn label(&self) -> String;

    /// Sends `req`, pushing streamed fragments to `deltas`, and returns the
    /// complete reply. To cancel, drop the returned future.
    async fn send(
        &self,
        req: &ChatRequest,
        deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError>;
}

/// Builds providers from settings and an API key.
#[async_trait]
pub trait ProviderFactory: Send + Sync {
    /// Makes the provider named `name`, configured by `cfg`, using `key`.
    fn make(&self, name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider>;

    /// The models OpenRouter offers that can run the agent. The default is
    /// for scripted factories: none.
    async fn openrouter_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(Vec::new())
    }

    /// The models of the Ollama server at `base_url` that can run the
    /// agent. The default is for scripted factories: none.
    async fn ollama_models(&self, _base_url: &str) -> Result<Vec<String>, ProviderError> {
        Ok(Vec::new())
    }
}

/// The factory used by the app: builds the real HTTP providers.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultProviders;

#[async_trait]
impl ProviderFactory for DefaultProviders {
    async fn openrouter_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        openrouter::fetch().await
    }

    async fn ollama_models(&self, base_url: &str) -> Result<Vec<String>, ProviderError> {
        ollama::fetch(base_url).await
    }

    fn make(&self, _name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider> {
        let provider = HttpProvider::new(cfg.clone(), key);
        // Only the recording binary of scripts/demos.sh reads the
        // variable: release builds never redirect the API.
        #[cfg(feature = "demo")]
        let provider = match demo_base_url(std::env::var(DEMO_AI_URL_VAR).ok()) {
            Some(url) => provider.with_base_url(&url),
            None => provider,
        };
        Arc::new(provider)
    }
}

/// The variable that points the recording binary (feature `demo`) at the
/// local replay server of demos/ai_replay.py.
#[cfg_attr(not(feature = "demo"), allow(dead_code))]
pub(crate) const DEMO_AI_URL_VAR: &str = "DATABASETUI_DEMO_AI_URL";

/// The API address that `value` (the variable's content) stands for: with
/// the `demo` feature, a non-empty value; without it, never one.
#[cfg(feature = "demo")]
fn demo_base_url(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

/// The API address that `value` (the variable's content) stands for: with
/// the `demo` feature, a non-empty value; without it, never one.
#[cfg(not(feature = "demo"))]
#[cfg_attr(not(test), allow(dead_code))]
fn demo_base_url(_value: Option<String>) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_url_only_with_the_demo_feature() {
        let got = demo_base_url(Some("http://127.0.0.1:9".into()));
        if cfg!(feature = "demo") {
            assert_eq!(got.as_deref(), Some("http://127.0.0.1:9"));
            assert_eq!(demo_base_url(Some(String::new())), None);
        } else {
            assert_eq!(got, None);
        }
        assert_eq!(demo_base_url(None), None);
    }
}
