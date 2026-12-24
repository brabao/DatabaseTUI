//! The Anthropic Messages API adapter: request body construction and the
//! streaming (SSE) reply reader, and the HTTP transport. OpenRouter serves
//! the same API for every company's models; what differs there is decided
//! by [`ProviderSettings::kind`].

pub mod http;
pub mod sse;

use serde_json::{json, Value};

use super::provider::ChatRequest;
use super::types::Turn;
use crate::config::settings::{ProviderKind, ProviderSettings};

pub use http::AnthropicProvider;
pub use sse::SseReader;

/// The most a reply may take, on the Anthropic API.
const MAX_TOKENS: u32 = 64_000;
/// The same on OpenRouter, which sets aside the cost of the longest reply
/// allowed and refuses the request (402) when the credit left does not
/// cover it.
const MAX_TOKENS_OPENROUTER: u32 = 16_000;

/// Builds the JSON body of a streaming `POST /v1/messages` request.
///
/// Assistant turns are sent as their stored `raw` content, unchanged, and
/// adjacent user-role messages (user text and tool results) are merged into
/// one, as the API requires alternating roles.
pub fn request_body(req: &ChatRequest, cfg: &ProviderSettings) -> Value {
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.schema,
                "strict": true,
            })
        })
        .collect();
    let max_tokens = match cfg.kind {
        ProviderKind::Anthropic => MAX_TOKENS,
        ProviderKind::OpenRouter => MAX_TOKENS_OPENROUTER,
    };
    let mut body = json!({
        "model": cfg.model,
        "max_tokens": max_tokens,
        "stream": true,
        "thinking": {"type": "adaptive", "display": "summarized"},
        "output_config": {"effort": cfg.effort.as_str()},
        "cache_control": {"type": "ephemeral"},
        "system": [{"type": "text", "text": req.system}],
        "tools": tools,
        "messages": messages(&req.turns),
    });
    // OpenRouter takes a list of models here and refuses "default".
    if cfg.kind == ProviderKind::Anthropic {
        body["fallbacks"] = json!("default");
    }
    body
}

/// Maps turns to API messages, merging adjacent user-role ones.
fn messages(turns: &[Turn]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for turn in turns {
        match turn {
            Turn::User(text) => push_user(&mut out, vec![json!({"type": "text", "text": text})]),
            Turn::ToolResults(results) => {
                let blocks = results
                    .iter()
                    .map(|r| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": r.call_id,
                            "content": r.content,
                            "is_error": r.is_error,
                        })
                    })
                    .collect();
                push_user(&mut out, blocks);
            }
            Turn::Assistant(a) => out.push(json!({"role": "assistant", "content": a.raw})),
            Turn::System(text) => out.push(json!({"role": "system", "content": text})),
        }
    }
    out
}

/// Appends user content blocks, extending the last message if it is a user one.
fn push_user(out: &mut Vec<Value>, blocks: Vec<Value>) {
    if let Some(Value::Array(content)) = out
        .last_mut()
        .filter(|m| m["role"] == "user")
        .and_then(|m| m.get_mut("content"))
    {
        content.extend(blocks);
        return;
    }
    out.push(json!({"role": "user", "content": blocks}));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::{
        AssistantTurn, Delta, ProviderError, Reply, StopReason, ToolCall, ToolOutput, ToolSpec,
        Usage,
    };

    fn cfg() -> ProviderSettings {
        ProviderSettings::default()
    }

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

    fn assistant(raw: Value) -> Turn {
        Turn::Assistant(AssistantTurn {
            text: String::new(),
            thinking: String::new(),
            calls: vec![],
            raw,
        })
    }

    #[test]
    fn body_has_the_fixed_fields() {
        let b = request_body(&req(vec![Turn::User("hi".into())]), &cfg());
        assert_eq!(b["model"], "claude-opus-5-5");
        assert_eq!(b["stream"], true);
        assert_eq!(b["max_tokens"], 64000);
        assert_eq!(
            b["thinking"],
            json!({"type":"adaptive","display":"summarized"})
        );
        assert_eq!(b["output_config"], json!({"effort":"high"}));
        assert_eq!(b["cache_control"], json!({"type":"ephemeral"}));
        assert_eq!(b["fallbacks"], "default");
        assert_eq!(b["system"], json!([{"type":"text","text":"be nice"}]));
        assert_eq!(b["tools"][0]["name"], "run_sql");
        assert_eq!(b["tools"][0]["description"], "Runs SQL");
        assert_eq!(b["tools"][0]["strict"], true);
        assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(
            b["messages"],
            json!([{"role":"user","content":[{"type":"text","text":"hi"}]}])
        );
        for k in ["temperature", "top_p", "top_k", "tool_choice"] {
            assert!(b.get(k).is_none(), "{k} must be absent");
        }
        assert!(!b.to_string().contains("budget_tokens"));
    }

    /// OpenRouter gets the same body but for the reply limit and the
    /// fallback models, whose "default" it refuses.
    #[test]
    fn openrouter_body_differs_in_two_fields() {
        let r = req(vec![Turn::User("hi".into())]);
        let mut ours = request_body(&r, &cfg());
        let b = request_body(
            &r,
            &ProviderSettings {
                model: "x-ai/grok-4.7".into(),
                ..ProviderSettings::of(ProviderKind::OpenRouter)
            },
        );
        assert_eq!(b["model"], "x-ai/grok-4.7");
        assert_eq!(b["max_tokens"], 16000);
        assert!(b.get("fallbacks").is_none());
        let fields = ours.as_object_mut().unwrap();
        fields.remove("fallbacks");
        fields.insert("model".into(), json!("x-ai/grok-4.7"));
        fields.insert("max_tokens".into(), json!(16000));
        assert_eq!(b, ours);
    }

    #[test]
    fn assistant_raw_is_sent_verbatim() {
        let raw = json!([
            {"type":"thinking","thinking":"hmm","signature":"SIG=="},
            {"type":"tool_use","id":"toolu_1","name":"run_sql","input":{"sql":"select 1"}}
        ]);
        let b = request_body(
            &req(vec![
                Turn::User("q".into()),
                assistant(raw.clone()),
                Turn::ToolResults(vec![ToolOutput {
                    call_id: "toolu_1".into(),
                    content: "1".into(),
                    is_error: false,
                }]),
            ]),
            &cfg(),
        );
        assert_eq!(b["messages"][1], json!({"role":"assistant","content":raw}));
        assert_eq!(
            b["messages"][2],
            json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_1","content":"1","is_error":false}
            ]})
        );
    }

    #[test]
    fn consecutive_user_turns_merge() {
        let b = request_body(
            &req(vec![
                Turn::User("first".into()),
                Turn::User("second".into()),
                assistant(json!([{"type":"text","text":"a"}])),
                Turn::ToolResults(vec![ToolOutput {
                    call_id: "t".into(),
                    content: "r".into(),
                    is_error: true,
                }]),
                Turn::User("after".into()),
            ]),
            &cfg(),
        );
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(
            m[0]["content"],
            json!([{"type":"text","text":"first"},{"type":"text","text":"second"}])
        );
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][1], json!({"type":"text","text":"after"}));
    }

    #[test]
    fn mode_message_becomes_a_system_message() {
        let b = request_body(
            &req(vec![
                Turn::User("a".into()),
                Turn::System("now free mode".into()),
                Turn::User("b".into()),
            ]),
            &cfg(),
        );
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1], json!({"role":"system","content":"now free mode"}));
    }

    const TEXT: &[u8] = include_bytes!("fixtures/text.sse");
    const TOOL_USE: &[u8] = include_bytes!("fixtures/tool_use.sse");
    const THINKING: &[u8] = include_bytes!("fixtures/thinking.sse");
    const REFUSAL: &[u8] = include_bytes!("fixtures/refusal.sse");
    const ERROR_MIDSTREAM: &[u8] = include_bytes!("fixtures/error_midstream.sse");
    const TRUNCATED: &[u8] = include_bytes!("fixtures/truncated.sse");
    const UNKNOWN_BLOCK: &[u8] = include_bytes!("fixtures/unknown_block.sse");
    const MALFORMED_BLOCK: &[u8] = include_bytes!("fixtures/malformed_block.sse");
    const MISMATCHED_DELTA: &[u8] = include_bytes!("fixtures/mismatched_delta.sse");

    fn read_all(bytes: &[u8]) -> (Vec<Delta>, Result<Reply, ProviderError>) {
        let mut r = SseReader::new();
        let mut deltas = Vec::new();
        match r.push(bytes) {
            Ok(d) => deltas.extend(d),
            Err(e) => return (deltas, Err(e)),
        }
        (deltas, r.finish())
    }

    #[test]
    fn text_fixture() {
        let (deltas, reply) = read_all(TEXT);
        assert_eq!(
            deltas,
            vec![Delta::Text("Olá, ".into()), Delta::Text("mundo ✓".into())]
        );
        let reply = reply.unwrap();
        assert_eq!(reply.stop, StopReason::EndTurn);
        assert_eq!(reply.turn.text, "Olá, mundo ✓");
        assert_eq!(
            reply.usage,
            Usage {
                input: 25,
                output: 12,
                cache_read: 10,
                cache_write: 5
            }
        );
        assert_eq!(
            reply.turn.raw,
            json!([{"type":"text","text":"Olá, mundo ✓"}])
        );
    }

    #[test]
    fn tool_use_fixture() {
        let (_, reply) = read_all(TOOL_USE);
        let reply = reply.unwrap();
        assert_eq!(reply.stop, StopReason::ToolUse);
        assert_eq!(
            reply.turn.calls,
            vec![ToolCall {
                id: "toolu_01".into(),
                name: "run_sql".into(),
                input: json!({"sql":"SELECT 'é' FROM t"}),
            }]
        );
        assert_eq!(
            reply.turn.raw[1]["input"],
            json!({"sql":"SELECT 'é' FROM t"})
        );
        assert_eq!(reply.turn.text, "Let me look.");
    }

    #[test]
    fn thinking_fixture() {
        let (deltas, reply) = read_all(THINKING);
        assert_eq!(deltas[0], Delta::Thinking("Let me think".into()));
        let reply = reply.unwrap();
        assert_eq!(reply.turn.thinking, "Let me think about it.");
        assert_eq!(reply.turn.text, "Done.");
        assert_eq!(reply.turn.raw[0]["type"], "thinking");
        assert_eq!(reply.turn.raw[0]["thinking"], "Let me think about it.");
        assert_eq!(reply.turn.raw[0]["signature"], "EqQBCgIYAhIM");
    }

    #[test]
    fn refusal_fixture() {
        let (_, reply) = read_all(REFUSAL);
        assert_eq!(reply.unwrap().stop, StopReason::Refusal);
    }

    #[test]
    fn error_midstream_fixture() {
        let (_, reply) = read_all(ERROR_MIDSTREAM);
        assert_eq!(reply.unwrap_err(), ProviderError::Overloaded);
    }

    #[test]
    fn other_error_is_protocol() {
        let sse = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"boom\"}}\n\n";
        let (_, reply) = read_all(sse);
        assert_eq!(reply.unwrap_err(), ProviderError::Protocol("boom".into()));
    }

    #[test]
    fn truncated_fixture() {
        let (_, reply) = read_all(TRUNCATED);
        assert_eq!(
            reply.unwrap_err(),
            ProviderError::Network("stream ended early".into())
        );
    }

    #[test]
    fn unknown_block_fixture() {
        let (_, reply) = read_all(UNKNOWN_BLOCK);
        let reply = reply.unwrap();
        assert_eq!(
            reply.turn.raw[0],
            json!({"type":"redacted_thinking","data":"EmwKAhgB"})
        );
        assert_eq!(reply.turn.raw[1], json!({"type":"text","text":"Hi"}));
        assert_eq!(reply.turn.text, "Hi");
    }

    /// A content block that is not an object, or a delta whose type does
    /// not belong to its block, is a protocol error, never a panic of the
    /// agent's task nor a field added to the block resent as `raw`.
    #[test]
    fn malformed_blocks_are_protocol_errors() {
        for fixture in [MALFORMED_BLOCK, MISMATCHED_DELTA] {
            let (_, reply) = read_all(fixture);
            assert!(
                matches!(reply, Err(ProviderError::Protocol(_))),
                "{reply:?}"
            );
        }
        let start = |block: &str| {
            format!(
                "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{block}}}\n\n"
            )
        };
        let delta = |d: &str| {
            format!("data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{d}}}\n\n")
        };
        let stop = "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n";
        let text = r#"{"type":"text","text":""}"#;
        let thinking = r#"{"type":"thinking","thinking":""}"#;
        let tool = r#"{"type":"tool_use","id":"t","name":"run_sql","input":{}}"#;
        let text_delta = r#"{"type":"text_delta","text":"x"}"#;
        let thinking_delta = r#"{"type":"thinking_delta","thinking":"x"}"#;
        let signature_delta = r#"{"type":"signature_delta","signature":"s"}"#;
        let json_delta = r#"{"type":"input_json_delta","partial_json":"{}"}"#;
        for (block, d) in [
            ("42", text_delta),
            ("[1]", json_delta),
            ("null", text_delta),
            (r#"{"text":""}"#, text_delta),
            (r#"{"type":7}"#, text_delta),
            (text, thinking_delta),
            (text, signature_delta),
            (text, json_delta),
            (thinking, text_delta),
            (thinking, json_delta),
            (tool, text_delta),
            (tool, signature_delta),
            (r#"{"type":"redacted_thinking","data":"x"}"#, text_delta),
        ] {
            let sse = format!("{}{}{stop}", start(block), delta(d));
            let mut r = SseReader::new();
            assert!(
                matches!(r.push(sse.as_bytes()), Err(ProviderError::Protocol(_))),
                "{block} {d}"
            );
        }
        // The matching ones still go through.
        for (block, d) in [
            (text, text_delta),
            (thinking, thinking_delta),
            (thinking, signature_delta),
            (tool, json_delta),
        ] {
            let sse = format!("{}{}{stop}", start(block), delta(d));
            let mut r = SseReader::new();
            assert!(r.push(sse.as_bytes()).is_ok(), "{block} {d}");
        }
    }

    #[test]
    fn invalid_tool_json_is_protocol_error() {
        let sse = "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"n\",\"input\":{}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{bad\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n";
        let mut r = SseReader::new();
        assert!(matches!(
            r.push(sse.as_bytes()),
            Err(ProviderError::Protocol(_))
        ));
    }

    #[test]
    fn crlf_and_multiline_data() {
        let sse = "event: ping\r\ndata: {\"type\":\r\ndata: \"ping\"}\r\n\r\nevent: message_stop\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n";
        let (_, reply) = read_all(sse.as_bytes());
        assert!(reply.is_ok());
    }

    #[test]
    fn bytes_split_anywhere() {
        for fixture in [TOOL_USE, TEXT, THINKING] {
            let (want_deltas, want) = read_all(fixture);
            let mut r = SseReader::new();
            let mut deltas = Vec::new();
            for b in fixture {
                deltas.extend(r.push(std::slice::from_ref(b)).unwrap());
            }
            assert_eq!(r.finish().unwrap(), want.unwrap());
            assert_eq!(deltas, want_deltas);
        }
    }
}
