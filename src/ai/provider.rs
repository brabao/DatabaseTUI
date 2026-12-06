//! The provider abstraction: one request/reply exchange with a language
//! model API, streaming fragments as they arrive.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;

use super::anthropic::AnthropicProvider;
use super::types::{Delta, ProviderError, Reply, ToolSpec, Turn};
use crate::config::settings::{ProviderKind, ProviderSettings};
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
pub trait ProviderFactory: Send + Sync {
    /// Makes the provider named `name`, configured by `cfg`, using `key`.
    fn make(&self, name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider>;
}

/// The factory used by the app: builds the real HTTP providers.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultProviders;

impl ProviderFactory for DefaultProviders {
    fn make(&self, _name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider> {
        match cfg.kind {
            ProviderKind::Anthropic => Arc::new(AnthropicProvider::new(cfg.clone(), key)),
        }
    }
}
