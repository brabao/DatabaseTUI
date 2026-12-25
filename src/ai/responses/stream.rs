//! Incremental reader of the Responses API's streaming reply.
//!
//! The fragments (`…delta` events) are only for the screen: the reply is
//! made of the finished items (`response.output_item.done`), kept as they
//! came because they go back in the next request.

use serde_json::Value;

use crate::ai::sse::SseFrames;
use crate::ai::types::{AssistantTurn, Delta, ProviderError, Reply, StopReason, ToolCall, Usage};

/// Between two messages, or two parts of the reasoning.
const PARAGRAPH: &str = "\n\n";

/// Rebuilds a [`Reply`] from the bytes of a streaming response.
#[derive(Debug, Default)]
pub struct ResponsesReader {
    /// The events of the stream.
    frames: SseFrames,
    /// The finished items (the future `raw`).
    items: Vec<Value>,
    /// Some answer text was streamed already.
    said: bool,
    /// Some reasoning was streamed already.
    thought: bool,
    stop: Option<StopReason>,
    usage: Usage,
}

impl ResponsesReader {
    /// Feeds bytes (split anywhere) and returns the fragments they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Delta>, ProviderError> {
        let mut deltas = Vec::new();
        for ev in self.frames.push(bytes)? {
            self.event(&ev, &mut deltas)?;
        }
        Ok(deltas)
    }

    /// Ends the stream and returns the complete reply.
    pub fn finish(mut self) -> Result<Reply, ProviderError> {
        let Some(stop) = self.stop.take() else {
            return Err(ProviderError::Network("stream ended early".into()));
        };
        self.drop_unfinished();
        let mut texts = Vec::new();
        let mut thoughts = Vec::new();
        let mut calls = Vec::new();
        let mut refused = false;
        for item in &self.items {
            match item["type"].as_str() {
                Some("message") => {
                    let mut text = String::new();
                    for part in parts(&item["content"]) {
                        text.push_str(part["text"].as_str().unwrap_or_default());
                        if let Some(refusal) = part["refusal"].as_str() {
                            refused = true;
                            text.push_str(refusal);
                        }
                    }
                    texts.push(text);
                }
                Some("reasoning") => {
                    let summary = parts(&item["summary"]).chain(parts(&item["content"]));
                    thoughts.extend(summary.filter_map(|p| Some(p["text"].as_str()?.to_string())));
                }
                Some("function_call") => calls.push(call(item)?),
                _ => {}
            }
        }
        let stop = match stop {
            StopReason::EndTurn if !calls.is_empty() => StopReason::ToolUse,
            StopReason::EndTurn if refused => StopReason::Refusal,
            other => other,
        };
        let join = |mut all: Vec<String>| {
            all.retain(|t| !t.is_empty());
            all.join(PARAGRAPH)
        };
        Ok(Reply {
            turn: AssistantTurn {
                text: join(texts),
                thinking: join(thoughts),
                calls,
                raw: Value::Array(self.items),
            },
            stop,
            usage: self.usage,
        })
    }

    /// A reply cut short (at the limit, by a filter) may end in a call
    /// without all its arguments or in reasoning that led to nothing, and
    /// neither can be sent back.
    fn drop_unfinished(&mut self) {
        self.items
            .retain(|i| i["type"] != "function_call" || i["status"] != "incomplete");
        while self.items.last().is_some_and(|i| i["type"] == "reasoning") {
            self.items.pop();
        }
    }

    /// Handles one event.
    fn event(&mut self, ev: &Value, deltas: &mut Vec<Delta>) -> Result<(), ProviderError> {
        let text = || ev["delta"].as_str().unwrap_or_default().to_string();
        match ev["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" | "response.refusal.delta" => {
                self.said = true;
                deltas.push(Delta::Text(text()));
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.thought = true;
                deltas.push(Delta::Thinking(text()));
            }
            "response.reasoning_summary_part.added" if self.thought => {
                deltas.push(Delta::Thinking(PARAGRAPH.into()));
            }
            "response.output_item.added" if self.said && ev["item"]["type"] == "message" => {
                deltas.push(Delta::Text(PARAGRAPH.into()));
            }
            "response.output_item.done" => {
                let item = &ev["item"];
                if !item["type"].is_string() {
                    return Err(ProviderError::Protocol("malformed output item".into()));
                }
                self.items.push(item.clone());
            }
            "response.completed" => self.end(&ev["response"], StopReason::EndTurn),
            "response.incomplete" => {
                let why = ev["response"]["incomplete_details"]["reason"].as_str();
                let stop = match why {
                    Some("max_output_tokens") => StopReason::MaxTokens,
                    Some("content_filter") => StopReason::Refusal,
                    other => StopReason::Other(other.unwrap_or("incomplete").to_string()),
                };
                self.end(&ev["response"], stop);
            }
            "response.failed" => return Err(failure(&ev["response"]["error"])),
            // The error's fields are in the event itself, or in `error`.
            "error" if ev["error"].is_object() => return Err(failure(&ev["error"])),
            "error" => return Err(failure(ev)),
            _ => {}
        }
        Ok(())
    }

    /// The response is over.
    fn end(&mut self, response: &Value, stop: StopReason) {
        let n = |v: &Value| v.as_u64().unwrap_or(0);
        let u = &response["usage"];
        let cache_read = n(&u["input_tokens_details"]["cached_tokens"]);
        let cache_write = n(&u["input_tokens_details"]["cache_write_tokens"]);
        self.usage = Usage {
            // The total counts the cached ones too.
            input: n(&u["input_tokens"]).saturating_sub(cache_read + cache_write),
            output: n(&u["output_tokens"]),
            cache_read,
            cache_write,
        };
        self.stop = Some(stop);
    }
}

/// The parts of a list that may not be there.
fn parts(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

/// Reads a `function_call` item.
fn call(item: &Value) -> Result<ToolCall, ProviderError> {
    let field = |key: &str| {
        item[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| ProviderError::Protocol(format!("function call without {key}")))
    };
    let arguments = field("arguments")?;
    let input = if arguments.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&arguments)
            .map_err(|e| ProviderError::Protocol(format!("invalid tool input JSON: {e}")))?
    };
    Ok(ToolCall {
        id: field("call_id")?,
        name: field("name")?,
        input,
    })
}

/// The error of a response that failed after it began.
fn failure(e: &Value) -> ProviderError {
    let message = e["message"].as_str().unwrap_or("unknown error").to_string();
    match e["code"].as_str() {
        Some("rate_limit_exceeded") => ProviderError::RateLimited,
        Some("insufficient_quota") => ProviderError::NoCredit,
        Some("server_error") => ProviderError::Overloaded,
        Some(_) => ProviderError::BadRequest(message),
        None => ProviderError::Protocol(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Real replies, asked through OpenRouter (ids and ciphertext cut).
    const CALL: &[u8] = include_bytes!("fixtures/call.sse");
    const ANSWER: &[u8] = include_bytes!("fixtures/answer.sse");

    fn read(bytes: &[u8]) -> (Vec<Delta>, Result<Reply, ProviderError>) {
        let mut r = ResponsesReader::default();
        match r.push(bytes) {
            Ok(d) => (d, r.finish()),
            Err(e) => (vec![], Err(e)),
        }
    }

    fn events(all: &[Value]) -> Vec<u8> {
        all.iter()
            .flat_map(|e| format!("data: {e}\n\n").into_bytes())
            .collect()
    }

    fn done(item: Value) -> Value {
        json!({"type": "response.output_item.done", "item": item})
    }

    fn completed() -> Value {
        json!({"type": "response.completed", "response": {}})
    }

    fn cut() -> Value {
        json!({"type": "response.incomplete",
               "response": {"incomplete_details": {"reason": "max_output_tokens"}}})
    }

    fn function_call(arguments: &str, status: &str) -> Value {
        json!({"type":"function_call","call_id":"c","name":"run_sql",
               "arguments":arguments,"status":status})
    }

    fn streamed(deltas: &[Delta]) -> (String, String) {
        let (mut text, mut thinking) = (String::new(), String::new());
        for d in deltas {
            match d {
                Delta::Text(t) => text.push_str(t),
                Delta::Thinking(t) => thinking.push_str(t),
            }
        }
        (text, thinking)
    }

    #[test]
    fn a_real_call_with_reasoning() {
        let (deltas, reply) = read(CALL);
        let reply = reply.unwrap();
        assert_eq!(reply.stop, StopReason::ToolUse);
        assert_eq!(reply.turn.calls.len(), 1);
        let c = &reply.turn.calls[0];
        assert_eq!(c.name, "run_sql");
        assert!(c.input["sql"].as_str().unwrap().contains("orders"));
        let raw = reply.turn.raw.as_array().unwrap();
        assert_eq!(raw[0]["type"], "reasoning");
        assert!(raw[0]["encrypted_content"].is_string());
        assert_eq!(raw[1]["call_id"], c.id.as_str());
        assert!(!reply.turn.thinking.is_empty());
        assert_eq!(streamed(&deltas).1, reply.turn.thinking);
        // 1357 in all, 1152 of them from the cache.
        assert_eq!(
            reply.usage,
            Usage {
                input: 205,
                output: 51,
                cache_read: 1152,
                cache_write: 0
            }
        );
    }

    #[test]
    fn a_real_answer() {
        let (deltas, reply) = read(ANSWER);
        let reply = reply.unwrap();
        assert_eq!(reply.stop, StopReason::EndTurn);
        assert!(reply.turn.text.contains("97 is prime"));
        assert_eq!(streamed(&deltas).0, reply.turn.text);
        assert!(reply.turn.calls.is_empty());
    }

    #[test]
    fn messages_and_reasoning_parts_are_paragraphs() {
        let say = |t: &str| {
            [
                json!({"type":"response.output_item.added","item":{"type":"message"}}),
                json!({"type":"response.output_text.delta","delta":t}),
                done(json!({"type":"message","content":[{"type":"output_text","text":t}]})),
            ]
        };
        let think = |t: &str| {
            [
                json!({"type":"response.reasoning_summary_part.added"}),
                json!({"type":"response.reasoning_summary_text.delta","delta":t}),
            ]
        };
        let mut all = Vec::new();
        all.extend(think("a"));
        all.extend(think("b"));
        all.push(done(json!({"type":"reasoning","summary":[
            {"type":"summary_text","text":"a"},{"type":"summary_text","text":"b"}]})));
        all.extend(say("one"));
        all.extend(say("two"));
        all.push(completed());
        let (deltas, reply) = read(&events(&all));
        let turn = reply.unwrap().turn;
        assert_eq!(turn.text, "one\n\ntwo");
        assert_eq!(turn.thinking, "a\n\nb");
        assert_eq!(streamed(&deltas), (turn.text, turn.thinking));
    }

    /// So is one that a filter cut, or that ends in reasoning alone.
    #[test]
    fn a_reply_cut_by_a_filter_can_be_followed() {
        let thought = json!({"type":"reasoning","summary":[]});
        let filtered = json!({"type":"response.incomplete",
            "response":{"incomplete_details":{"reason":"content_filter"}}});
        for (items, end, stop) in [
            (
                vec![thought.clone(), function_call("{\"sq", "incomplete")],
                filtered,
                StopReason::Refusal,
            ),
            (vec![thought], completed(), StopReason::EndTurn),
        ] {
            let mut all: Vec<Value> = items.into_iter().map(done).collect();
            all.push(end);
            let reply = read(&events(&all)).1.unwrap();
            assert_eq!(reply.stop, stop);
            assert_eq!(reply.turn.raw, json!([]));
        }
    }

    /// What cannot be sent back is left out of a reply cut at the limit.
    #[test]
    fn a_reply_cut_at_the_limit() {
        let thought = json!({"type":"reasoning","summary":[]});
        let (_, reply) = read(&events(&[
            done(thought.clone()),
            done(function_call("{\"sql\":\"sel", "incomplete")),
            cut(),
        ]));
        let reply = reply.unwrap();
        assert_eq!(reply.stop, StopReason::MaxTokens);
        assert_eq!(reply.turn.raw, json!([]));
        assert!(reply.turn.calls.is_empty());
        // A whole call stays, with the reasoning it follows.
        let (_, reply) = read(&events(&[
            done(thought),
            done(function_call("{}", "completed")),
            cut(),
        ]));
        let reply = reply.unwrap();
        assert_eq!(reply.turn.raw.as_array().unwrap().len(), 2);
        assert_eq!(reply.turn.calls.len(), 1);
    }

    #[test]
    fn refusals() {
        let (_, reply) = read(&events(&[
            done(json!({"type":"message","content":[{"type":"refusal","refusal":"No."}]})),
            completed(),
        ]));
        let reply = reply.unwrap();
        assert_eq!(
            (reply.stop, reply.turn.text.as_str()),
            (StopReason::Refusal, "No.")
        );
        let filtered = json!({"type":"response.incomplete",
            "response":{"incomplete_details":{"reason":"content_filter"}}});
        assert_eq!(
            read(&events(&[filtered])).1.unwrap().stop,
            StopReason::Refusal
        );
    }

    #[test]
    fn failures() {
        let failed = |code: Value| {
            let e = json!({"type":"response.failed",
                "response":{"error":{"code":code,"message":"m"}}});
            read(&events(&[e])).1.unwrap_err()
        };
        assert_eq!(
            failed(json!("rate_limit_exceeded")),
            ProviderError::RateLimited
        );
        assert_eq!(failed(json!("server_error")), ProviderError::Overloaded);
        assert_eq!(failed(json!("insufficient_quota")), ProviderError::NoCredit);
        assert_eq!(
            failed(json!("invalid_prompt")),
            ProviderError::BadRequest("m".into())
        );
        assert_eq!(failed(json!(null)), ProviderError::Protocol("m".into()));
        for e in [
            json!({"type":"error","code":"server_error","message":"m"}),
            json!({"type":"error","error":{"code":"server_error","message":"m"}}),
        ] {
            assert_eq!(
                read(&events(&[e])).1.unwrap_err(),
                ProviderError::Overloaded
            );
        }
    }

    #[test]
    fn cut_or_malformed_streams() {
        let half = &CALL[..CALL.len() / 2];
        assert!(matches!(read(half).1, Err(ProviderError::Network(_))));
        for bad in [
            done(json!({"id": "x"})),
            done(json!({"type":"function_call","name":"run_sql","arguments":"{}"})),
            done(function_call("{nope", "completed")),
        ] {
            let reply = read(&events(&[bad.clone(), completed()])).1;
            assert!(matches!(reply, Err(ProviderError::Protocol(_))), "{bad}");
        }
    }
}
