//! The Responses API, which OpenAI and xAI serve: request body construction
//! and the streaming reply reader.
//!
//! Nothing is kept on the provider's side (`store: false`): the whole
//! conversation goes in every request, with the model's own reasoning,
//! encrypted, among it.

mod stream;

use serde_json::{json, Value};

use super::provider::ChatRequest;
use super::types::{ToolOutput, Turn};
use crate::config::settings::{Effort, ProviderKind, ProviderSettings};

pub use stream::ResponsesReader;

/// The most a reply may take, its reasoning included.
const MAX_OUTPUT_TOKENS: u32 = 32_000;

/// Builds the JSON body of a streaming `POST /v1/responses` request.
/// `summary`: whether to ask for the reasoning's summary, which OpenAI
/// refuses to some organizations.
pub fn request_body(req: &ChatRequest, cfg: &ProviderSettings, summary: bool) -> Value {
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "name": t.name,
                "description": t.description,
                "parameters": t.schema,
                "strict": true,
            })
        })
        .collect();
    let effort = match (cfg.kind, cfg.effort) {
        // xAI's scale ends there.
        (ProviderKind::XAi, Effort::Max) => Effort::Xhigh,
        (_, e) => e,
    };
    let mut reasoning = json!({"effort": effort.as_str()});
    if summary {
        reasoning["summary"] = json!("auto");
    }
    json!({
        "model": cfg.model,
        "instructions": req.system,
        "input": input(&req.turns),
        "tools": tools,
        "reasoning": reasoning,
        "include": ["reasoning.encrypted_content"],
        "max_output_tokens": MAX_OUTPUT_TOKENS,
        "store": false,
        "stream": true,
    })
}

/// Maps turns to input items; the model's own go back as they came.
fn input(turns: &[Turn]) -> Vec<Value> {
    let message = |role: &str, text: &str| {
        json!({
            "type": "message",
            "role": role,
            "content": [{"type": "input_text", "text": text}],
        })
    };
    let mut out = Vec::new();
    for turn in turns {
        match turn {
            Turn::User(text) => out.push(message("user", text)),
            Turn::System(text) => out.push(message("developer", text)),
            Turn::Assistant(a) => out.extend(a.raw.as_array().into_iter().flatten().cloned()),
            Turn::ToolResults(results) => out.extend(results.iter().map(tool_output)),
        }
    }
    out
}

/// A tool's result. There is no error field, so the text says it.
fn tool_output(r: &ToolOutput) -> Value {
    let output = if r.is_error {
        format!("Error: {}", r.content)
    } else {
        r.content.clone()
    };
    json!({"type": "function_call_output", "call_id": r.call_id, "output": output})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::{AssistantTurn, ToolSpec};

    fn req(turns: Vec<Turn>) -> ChatRequest {
        ChatRequest {
            system: "be nice".into(),
            tools: vec![ToolSpec {
                name: "run_sql",
                description: "Runs SQL",
                schema: json!({"type":"object","properties":{"sql":{"type":"string"}}}),
            }],
            turns,
        }
    }

    #[test]
    fn body_has_the_fixed_fields() {
        let cfg = ProviderSettings::of(ProviderKind::OpenAi);
        let r = req(vec![Turn::User("hi".into())]);
        assert_eq!(
            request_body(&r, &cfg, true),
            json!({
                "model": "gpt-6.2-sol",
                "instructions": "be nice",
                "input": [{"type":"message","role":"user",
                           "content":[{"type":"input_text","text":"hi"}]}],
                "tools": [{"type":"function","name":"run_sql","description":"Runs SQL",
                           "parameters":{"type":"object","properties":{"sql":{"type":"string"}}},
                           "strict":true}],
                "reasoning": {"effort":"high","summary":"auto"},
                "include": ["reasoning.encrypted_content"],
                "max_output_tokens": 32000,
                "store": false,
                "stream": true,
            })
        );
        assert_eq!(
            request_body(&r, &cfg, false)["reasoning"],
            json!({"effort":"high"})
        );
    }

    #[test]
    fn xai_has_no_max_effort() {
        let effort = |kind| {
            let cfg = ProviderSettings {
                effort: Effort::Max,
                ..ProviderSettings::of(kind)
            };
            request_body(&req(vec![]), &cfg, true)["reasoning"]["effort"].clone()
        };
        assert_eq!(effort(ProviderKind::OpenAi), "max");
        assert_eq!(effort(ProviderKind::XAi), "xhigh");
    }

    #[test]
    fn the_models_items_go_back_as_they_came() {
        let raw = json!([
            {"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"gAAA"},
            {"type":"function_call","id":"fc_1","call_id":"c1","name":"run_sql",
             "arguments":"{\"sql\":\"select 1\"}","status":"completed"},
        ]);
        let out = |id: &str, is_error| ToolOutput {
            call_id: id.into(),
            content: "x".into(),
            is_error,
        };
        let b = request_body(
            &req(vec![
                Turn::User("q".into()),
                Turn::Assistant(AssistantTurn {
                    text: String::new(),
                    thinking: String::new(),
                    calls: vec![],
                    raw: raw.clone(),
                }),
                Turn::ToolResults(vec![out("c1", false), out("c2", true)]),
                Turn::System("now free mode".into()),
            ]),
            &ProviderSettings::of(ProviderKind::XAi),
            true,
        );
        let input = b["input"].as_array().unwrap();
        assert_eq!(input[1..3], *raw.as_array().unwrap());
        assert_eq!(
            input[3],
            json!({"type":"function_call_output","call_id":"c1","output":"x"})
        );
        assert_eq!(input[4]["output"], "Error: x");
        assert_eq!(input[5]["role"], "developer");
        assert_eq!(input.len(), 6);
    }
}
