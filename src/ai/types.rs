//! Provider-neutral conversation types shared by the agent loop and the
//! provider adapters. The conversation history is append-only: a [`Turn`]
//! already sent is never edited, reordered or removed.

use std::ops::AddAssign;

use serde_json::Value;

use crate::i18n::{tr, trf, Msg};

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// The tool's name.
    pub name: &'static str,
    /// What the tool does, for the model.
    pub description: &'static str,
    /// JSON Schema of the tool's input.
    pub schema: Value,
}

/// A tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The provider's id for this call.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The call's arguments.
    pub input: Value,
}

/// The result of a tool call, sent back to the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    /// The id of the call this answers.
    pub call_id: String,
    /// The result text.
    pub content: String,
    /// Whether the call failed.
    pub is_error: bool,
}

/// One assistant message.
#[derive(Debug, Clone, PartialEq)]
pub struct AssistantTurn {
    /// The visible text.
    pub text: String,
    /// The (summarized) reasoning, if any.
    pub thinking: String,
    /// The tool calls requested.
    pub calls: Vec<ToolCall>,
    /// The provider's original `content` array, resent unchanged (opaque to
    /// the agent).
    pub raw: Value,
}

/// One entry of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Turn {
    /// A user message.
    User(String),
    /// An assistant message.
    Assistant(AssistantTurn),
    /// The results of the previous assistant turn's tool calls.
    ToolResults(Vec<ToolOutput>),
    /// A note from the app (for example a mode change), shown to the model.
    System(String),
}

/// Why the model stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum StopReason {
    /// The model finished its answer.
    EndTurn,
    /// The model wants tool results.
    ToolUse,
    /// The output limit was reached.
    MaxTokens,
    /// The model declined to answer.
    Refusal,
    /// Any other provider-specific reason.
    Other(String),
}

/// Token accounting of one or more replies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Input tokens.
    pub input: u64,
    /// Output tokens.
    pub output: u64,
    /// Input tokens read from the cache.
    pub cache_read: u64,
    /// Input tokens written to the cache.
    pub cache_write: u64,
}

impl AddAssign for Usage {
    fn add_assign(&mut self, rhs: Usage) {
        self.input += rhs.input;
        self.output += rhs.output;
        self.cache_read += rhs.cache_read;
        self.cache_write += rhs.cache_write;
    }
}

/// A streamed fragment of the reply in progress.
#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    /// More visible text.
    Text(String),
    /// More reasoning text.
    Thinking(String),
}

/// A complete reply from the provider.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The assistant message.
    pub turn: AssistantTurn,
    /// Why the model stopped.
    pub stop: StopReason,
    /// Tokens used.
    pub usage: Usage,
}

/// A provider failure.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderError {
    /// The API key was rejected.
    Auth,
    /// The account has no credit left for the request.
    NoCredit,
    /// Too many requests.
    RateLimited,
    /// The provider is overloaded.
    Overloaded,
    /// The request was rejected, with the API's message.
    BadRequest(String),
    /// Nothing answers at the Ollama server's address (given).
    NotRunning(String),
    /// A connection or transport failure.
    Network(String),
    /// A reply that could not be understood, or a cut stream.
    Protocol(String),
}

impl ProviderError {
    /// Localized, user-facing text of the error.
    pub fn localized(&self) -> String {
        match self {
            ProviderError::Auth => tr(Msg::AiErrorAuth).to_string(),
            ProviderError::NoCredit => tr(Msg::AiErrorNoCredit).to_string(),
            ProviderError::RateLimited => tr(Msg::AiErrorRateLimited).to_string(),
            ProviderError::Overloaded => tr(Msg::AiErrorOverloaded).to_string(),
            ProviderError::BadRequest(m) => trf(Msg::AiErrorBadRequest, &[("msg", m)]),
            ProviderError::NotRunning(url) => trf(Msg::AiErrorNotRunning, &[("url", url)]),
            ProviderError::Network(m) => trf(Msg::AiErrorNetwork, &[("msg", m)]),
            ProviderError::Protocol(m) => trf(Msg::AiErrorProtocol, &[("msg", m)]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_adds_fieldwise() {
        let mut u = Usage {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
        };
        u += Usage {
            input: 10,
            output: 20,
            cache_read: 30,
            cache_write: 40,
        };
        assert_eq!(
            u,
            Usage {
                input: 11,
                output: 22,
                cache_read: 33,
                cache_write: 44
            }
        );
    }

    #[test]
    fn errors_localize_with_detail() {
        assert!(ProviderError::BadRequest("boom".into())
            .localized()
            .contains("boom"));
        assert!(ProviderError::Network("down".into())
            .localized()
            .contains("down"));
        assert!(ProviderError::Protocol("cut".into())
            .localized()
            .contains("cut"));
        assert!(ProviderError::NotRunning("http://box".into())
            .localized()
            .contains("http://box"));
        assert!(!ProviderError::Auth.localized().is_empty());
        assert!(!ProviderError::NoCredit.localized().is_empty());
        assert!(!ProviderError::RateLimited.localized().is_empty());
        assert!(!ProviderError::Overloaded.localized().is_empty());
    }
}
