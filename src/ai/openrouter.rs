//! OpenRouter's model catalog: which of its models can run the agent, with
//! their context and price. The catalog is public: asking for it sends
//! neither the API key nor anything about the user.

use futures_util::StreamExt;
use serde_json::Value;

use super::http::{build_client, transport_error, ClientOptions};
use super::types::ProviderError;

/// The models that can call tools, which the agent works through.
const CATALOG_URL: &str = "https://openrouter.ai/api/v1/models?supported_parameters=tools";
/// The API the agent talks to (see [`super::anthropic`]).
const MESSAGES_API: &str = "/api/v1/messages";
/// The most of a catalog that is read (it is under 1 MB today).
const MAX_BYTES: usize = 16 * 1024 * 1024;

/// The models listed first: each one explored a database with the agent's
/// tools and found why a sum was wrong (a `JOIN` that repeats rows). Many
/// others call the tools and then answer wrongly with confidence.
pub const RECOMMENDED: &[&str] = &[
    "anthropic/claude-opus-5.5",
    "anthropic/claude-sonnet-5.6",
    "openai/gpt-6.2-sol",
    "openai/gpt-6-luna",
    "x-ai/grok-4.7",
    "google/gemini-4-neon",
    "google/gemini-3.8-flash",
    "deepseek/deepseek-v4.1-flash",
];

/// One model of the catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    /// Its id, `company/model`.
    pub id: String,
    /// Tokens it can read.
    pub context: Option<u64>,
    /// Price of a million input and output tokens, in US dollars; `None`
    /// when it varies (OpenRouter's own routers).
    pub price: Option<(f64, f64)>,
}

impl ModelInfo {
    /// Whether it is one of the [`RECOMMENDED`].
    pub fn recommended(&self) -> bool {
        RECOMMENDED.contains(&self.id.as_str())
    }
}

/// Reads a catalog: the models that answer the Messages API, the
/// recommended first (in their order), then as OpenRouter lists them. An
/// entry that is not understood is skipped.
pub fn parse(body: &str) -> Result<Vec<ModelInfo>, ProviderError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| ProviderError::Protocol(format!("invalid model list: {e}")))?;
    let data = v["data"]
        .as_array()
        .ok_or_else(|| ProviderError::Protocol("invalid model list".into()))?;
    let mut models: Vec<ModelInfo> = data.iter().filter_map(model).collect();
    let rank = |m: &ModelInfo| {
        RECOMMENDED
            .iter()
            .position(|r| *r == m.id)
            .unwrap_or(RECOMMENDED.len())
    };
    // Stable: the others keep their order.
    models.sort_by_key(rank);
    Ok(models)
}

/// One entry of the catalog, if it can run the agent.
fn model(v: &Value) -> Option<ModelInfo> {
    let id = v["id"].as_str()?;
    let served = v["endpoints"]
        .as_array()
        .is_none_or(|all| all.iter().any(|e| e == MESSAGES_API));
    // Batch variants answer hours later.
    if !served || id.ends_with(":batch") || id.chars().any(char::is_control) {
        return None;
    }
    let price = |key: &str| {
        let per_token: f64 = v["pricing"][key].as_str()?.parse().ok()?;
        // A negative price means that it varies.
        (per_token.is_finite() && per_token >= 0.0).then_some(per_token * 1e6)
    };
    Some(ModelInfo {
        id: id.to_string(),
        context: v["context_length"].as_u64(),
        price: price("prompt").zip(price("completion")),
    })
}

/// Asks OpenRouter for its catalog.
pub async fn fetch() -> Result<Vec<ModelInfo>, ProviderError> {
    let client = tokio::task::spawn_blocking(|| build_client(ClientOptions::default()))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
        .map_err(ProviderError::Network)?;
    let resp = client
        .get(CATALOG_URL)
        .send()
        .await
        .map_err(|e| transport_error(&e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ProviderError::BadRequest(status.to_string()));
    }
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.map_err(|e| transport_error(&e))?);
        if body.len() > MAX_BYTES {
            return Err(ProviderError::Protocol("the model list is too big".into()));
        }
    }
    parse(&String::from_utf8_lossy(&body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str) -> Value {
        json!({
            "id": id,
            "context_length": 1_000_000,
            "pricing": {"prompt": "0.000002", "completion": "0.00001"},
            "endpoints": ["/api/v1/chat/completions", "/api/v1/messages"],
        })
    }

    fn ids(data: Value) -> Vec<String> {
        parse(&json!({ "data": data }).to_string())
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    #[test]
    fn reads_context_and_price_per_million() {
        let m = &parse(&json!({"data": [entry("a/b")]}).to_string()).unwrap()[0];
        assert_eq!((m.id.as_str(), m.context), ("a/b", Some(1_000_000)));
        let (input, output) = m.price.unwrap();
        assert!((input - 2.0).abs() < 1e-9 && (output - 10.0).abs() < 1e-9);
        assert!(!m.recommended());
    }

    #[test]
    fn recommended_come_first_and_the_rest_keep_their_order() {
        let got = ids(json!([
            entry("z/z"),
            entry("x-ai/grok-4.7"),
            entry("a/a"),
            entry("openai/gpt-6.2-sol"),
        ]));
        assert_eq!(got, ["openai/gpt-6.2-sol", "x-ai/grok-4.7", "z/z", "a/a"]);
    }

    #[test]
    fn models_that_cannot_run_the_agent_are_left_out() {
        let mut other_api = entry("a/other-api");
        other_api["endpoints"] = json!(["/api/v1/batches"]);
        let mut unknown = entry("a/unknown-apis");
        unknown["endpoints"] = Value::Null;
        let got = ids(json!([
            other_api,
            entry("a/b:batch"),
            entry("a/\u{1b}[31m"),
            {"name": "no id"},
            unknown,
        ]));
        assert_eq!(got, ["a/unknown-apis"]);
    }

    #[test]
    fn a_varying_or_missing_price_is_none() {
        let mut router = entry("openrouter/auto");
        router["pricing"] = json!({"prompt": "-1", "completion": "-1"});
        let mut bare = entry("a/b");
        bare["pricing"] = Value::Null;
        bare["context_length"] = Value::Null;
        let got = parse(&json!({"data": [router, bare]}).to_string()).unwrap();
        assert!(got.iter().all(|m| m.price.is_none()));
        assert_eq!(got[1].context, None);
    }

    #[test]
    fn garbage_is_a_protocol_error() {
        for body in ["<html>", "{}", r#"{"data": 3}"#] {
            assert!(
                matches!(parse(body), Err(ProviderError::Protocol(_))),
                "{body}"
            );
        }
    }
}
