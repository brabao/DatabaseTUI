//! The provider abstraction: one request/reply exchange with a language
//! model API (or an agent standing in for one, see [`super::acp`]),
//! streaming fragments as they arrive.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;

use super::acp::AcpProvider;
use super::anthropic::AnthropicProvider;
use super::types::{Delta, ProviderError, Reply, ToolSpec, Turn};
use crate::config::settings::{LadderRung, ProviderKind, ProviderSettings};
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
    /// Which conversation the request belongs to: the same key for every
    /// question of one conversation, another for the next one. A provider
    /// that keeps the conversation's context itself (an ACP agent) tells
    /// its sessions apart by it; the others ignore it.
    pub conversation: u64,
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

    /// The named steps of the provider's ladder (model and effort each),
    /// in order; empty when it has none.
    fn ladder(&self) -> Vec<LadderRung> {
        Vec::new()
    }

    /// The name of the ladder's step in use; `None` when the model and
    /// effort match none, or there is no ladder.
    fn rung(&self) -> Option<String> {
        None
    }

    /// Switches to the step named `name`; `false` when there is none.
    fn set_rung(&self, _name: &str) -> bool {
        false
    }

    /// Whether the provider is an agent with tools of its own, which the
    /// app then neither describes in the prompt nor runs.
    fn has_own_tools(&self) -> bool {
        false
    }
}

/// Builds providers from settings and an API key.
pub trait ProviderFactory: Send + Sync {
    /// Makes the provider named `name`, configured by `cfg`, using `key`.
    fn make(&self, name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider>;
}

/// The factory used by the app: builds the real providers.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultProviders;

impl ProviderFactory for DefaultProviders {
    fn make(&self, name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider> {
        match cfg.kind {
            ProviderKind::Anthropic => {
                let provider = AnthropicProvider::new(cfg.clone(), key);
                // Only the recording binary of scripts/demos.sh reads the
                // variable: release builds never redirect the API.
                #[cfg(feature = "demo")]
                let provider = match demo_base_url(std::env::var(DEMO_AI_URL_VAR).ok()) {
                    Some(url) => provider.with_base_url(&url),
                    None => provider,
                };
                Arc::new(provider)
            }
            // An agent needs no key: `key` is unused here.
            ProviderKind::Acp => Arc::new(AcpProvider::new(name, cfg.clone(), acp_cwd())),
        }
    }
}

/// Where an ACP agent runs: the SQL workspace, the folder the Files panel
/// shows (the working directory when it cannot be resolved).
fn acp_cwd() -> PathBuf {
    crate::paths::AppPaths::resolve()
        .map(|p| p.workspace_dir)
        .unwrap_or_else(|_| PathBuf::from("."))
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

    /// A provider that only answers, for the trait's defaults.
    struct Plain;

    #[async_trait]
    impl Provider for Plain {
        fn label(&self) -> String {
            "plain".into()
        }

        async fn send(
            &self,
            _req: &ChatRequest,
            _deltas: &UnboundedSender<Delta>,
        ) -> Result<Reply, ProviderError> {
            Ok(crate::ai::testing::text("ok"))
        }
    }

    #[tokio::test]
    async fn a_provider_without_a_ladder_has_none() {
        let p = Plain;
        assert!(p.ladder().is_empty());
        assert_eq!(p.rung(), None);
        assert!(!p.set_rung("fast"));
        assert!(!p.has_own_tools());
    }

    #[test]
    fn an_acp_entry_makes_an_acp_provider_without_a_key() {
        let cfg = ProviderSettings {
            kind: ProviderKind::Acp,
            ..ProviderSettings::default()
        };
        let p = DefaultProviders.make("opencode", &cfg, Secret::new(String::new()));
        assert!(p.has_own_tools());
        assert!(p.label().starts_with("opencode · "));
    }
}
