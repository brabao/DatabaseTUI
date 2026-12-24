//! Incremental reader of the Anthropic streaming (SSE) reply.
//!
//! Bytes are buffered (not strings) so a chunk may end inside a multibyte
//! character. Each event's `data:` JSON carries a `type` field, which is what
//! drives the reader; the `event:` line is not needed.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::ai::types::{AssistantTurn, Delta, ProviderError, Reply, StopReason, ToolCall, Usage};

/// Rebuilds a [`Reply`] from the bytes of a streaming response.
pub struct SseReader {
    /// Bytes of the line in progress (and any complete lines not yet handled).
    buf: Vec<u8>,
    /// `data:` lines of the event in progress.
    data: Vec<String>,
    /// The content blocks rebuilt so far (the future `raw`).
    blocks: Vec<Value>,
    /// Accumulated `input_json_delta` text per block index.
    tool_json: HashMap<usize, String>,
    stop: Option<StopReason>,
    usage: Usage,
    done: bool,
}

impl Default for SseReader {
    fn default() -> Self {
        Self::new()
    }
}

impl SseReader {
    /// An empty reader.
    pub fn new() -> Self {
        SseReader {
            buf: Vec::new(),
            data: Vec::new(),
            blocks: Vec::new(),
            tool_json: HashMap::new(),
            stop: None,
            usage: Usage::default(),
            done: false,
        }
    }

    /// Feeds bytes (split anywhere) and returns the fragments they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Delta>, ProviderError> {
        self.buf.extend_from_slice(bytes);
        let mut deltas = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.line(&line, &mut deltas)?;
        }
        Ok(deltas)
    }

    /// Ends the stream and returns the complete reply.
    pub fn finish(self) -> Result<Reply, ProviderError> {
        if !self.done {
            return Err(ProviderError::Network("stream ended early".into()));
        }
        let mut text = String::new();
        let mut thinking = String::new();
        let mut calls = Vec::new();
        for b in &self.blocks {
            match b["type"].as_str() {
                Some("text") => text.push_str(b["text"].as_str().unwrap_or_default()),
                Some("thinking") => thinking.push_str(b["thinking"].as_str().unwrap_or_default()),
                Some("tool_use") => calls.push(ToolCall {
                    id: b["id"].as_str().unwrap_or_default().to_string(),
                    name: b["name"].as_str().unwrap_or_default().to_string(),
                    input: b["input"].clone(),
                }),
                _ => {}
            }
        }
        Ok(Reply {
            turn: AssistantTurn {
                text,
                thinking,
                calls,
                raw: Value::Array(self.blocks),
            },
            stop: self.stop.unwrap_or(StopReason::EndTurn),
            usage: self.usage,
        })
    }

    /// Handles one line (without its terminator).
    fn line(&mut self, line: &[u8], deltas: &mut Vec<Delta>) -> Result<(), ProviderError> {
        if line.is_empty() {
            if self.data.is_empty() {
                return Ok(());
            }
            let payload = self.data.join("\n");
            self.data.clear();
            return self.event(&payload, deltas);
        }
        if line[0] == b':' {
            return Ok(());
        }
        let (field, value) = match line.iter().position(|&b| b == b':') {
            Some(i) => {
                let v = &line[i + 1..];
                (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
            }
            None => (line, &line[line.len()..]),
        };
        if field == b"data" {
            let v = std::str::from_utf8(value)
                .map_err(|_| ProviderError::Protocol("invalid UTF-8 in stream".into()))?;
            self.data.push(v.to_string());
        }
        Ok(())
    }

    /// Handles one complete event's JSON payload.
    fn event(&mut self, payload: &str, deltas: &mut Vec<Delta>) -> Result<(), ProviderError> {
        let ev: Value = serde_json::from_str(payload)
            .map_err(|e| ProviderError::Protocol(format!("invalid event JSON: {e}")))?;
        match ev["type"].as_str().unwrap_or_default() {
            "message_start" => self.read_usage(&ev["message"]["usage"]),
            "content_block_start" => {
                let i = index(&ev)?;
                if i != self.blocks.len() {
                    return Err(ProviderError::Protocol("unexpected block index".into()));
                }
                let block = &ev["content_block"];
                // Every block is an object with a type: the deltas and the
                // tool input are set as its fields.
                if !block.is_object() || !block["type"].is_string() {
                    return Err(ProviderError::Protocol("malformed content block".into()));
                }
                self.blocks.push(block.clone());
            }
            "content_block_delta" => self.block_delta(&ev, deltas)?,
            "content_block_stop" => {
                let i = index(&ev)?;
                if let Some(json_text) = self.tool_json.remove(&i) {
                    let input = if json_text.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&json_text).map_err(|e| {
                            ProviderError::Protocol(format!("invalid tool input JSON: {e}"))
                        })?
                    };
                    if let Some(b) = self.blocks.get_mut(i) {
                        b["input"] = input;
                    }
                }
            }
            "message_delta" => {
                if let Some(s) = ev["delta"]["stop_reason"].as_str() {
                    self.stop = Some(match s {
                        "end_turn" => StopReason::EndTurn,
                        "tool_use" => StopReason::ToolUse,
                        "max_tokens" => StopReason::MaxTokens,
                        "refusal" => StopReason::Refusal,
                        other => StopReason::Other(other.to_string()),
                    });
                }
                self.read_usage(&ev["usage"]);
            }
            "message_stop" => self.done = true,
            "error" => {
                let e = &ev["error"];
                return Err(match e["type"].as_str() {
                    Some("overloaded_error") => ProviderError::Overloaded,
                    Some("rate_limit_error") => ProviderError::RateLimited,
                    Some("billing_error") => ProviderError::NoCredit,
                    _ => ProviderError::Protocol(
                        e["message"].as_str().unwrap_or("unknown error").to_string(),
                    ),
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Applies one `content_block_delta`.
    fn block_delta(&mut self, ev: &Value, deltas: &mut Vec<Delta>) -> Result<(), ProviderError> {
        let i = index(ev)?;
        let d = &ev["delta"];
        let block = self
            .blocks
            .get_mut(i)
            .ok_or_else(|| ProviderError::Protocol("delta for unknown block".into()))?;
        let kind = d["type"].as_str().unwrap_or_default();
        // The block type each known delta belongs to; a delta of another
        // block would add its fields to this one (resent as `raw`).
        let belongs = match kind {
            "text_delta" => Some("text"),
            "thinking_delta" | "signature_delta" => Some("thinking"),
            "input_json_delta" => Some("tool_use"),
            _ => None,
        };
        if belongs.is_some_and(|t| block["type"].as_str() != Some(t)) {
            return Err(ProviderError::Protocol(format!(
                "{kind} for a block of another type"
            )));
        }
        match kind {
            "text_delta" => {
                let t = d["text"].as_str().unwrap_or_default();
                append(block, "text", t);
                deltas.push(Delta::Text(t.to_string()));
            }
            "thinking_delta" => {
                let t = d["thinking"].as_str().unwrap_or_default();
                append(block, "thinking", t);
                deltas.push(Delta::Thinking(t.to_string()));
            }
            "signature_delta" => {
                block["signature"] = d["signature"].clone();
            }
            "input_json_delta" => {
                let t = d["partial_json"].as_str().unwrap_or_default();
                self.tool_json.entry(i).or_default().push_str(t);
            }
            _ => {}
        }
        Ok(())
    }

    /// Takes the usage fields present in `u` (cumulative values replace).
    fn read_usage(&mut self, u: &Value) {
        let set = |key: &str, slot: &mut u64| {
            if let Some(n) = u[key].as_u64() {
                *slot = n;
            }
        };
        set("input_tokens", &mut self.usage.input);
        set("output_tokens", &mut self.usage.output);
        set("cache_read_input_tokens", &mut self.usage.cache_read);
        set("cache_creation_input_tokens", &mut self.usage.cache_write);
    }
}

/// The `index` field of a block event.
fn index(ev: &Value) -> Result<usize, ProviderError> {
    ev["index"]
        .as_u64()
        .map(|n| n as usize)
        .ok_or_else(|| ProviderError::Protocol("event without index".into()))
}

/// Appends `more` to the string field `key` of `block`.
fn append(block: &mut Value, key: &str, more: &str) {
    let cur = block[key].as_str().unwrap_or_default();
    block[key] = Value::String(format!("{cur}{more}"));
}
