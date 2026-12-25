//! The framing of server-sent events, common to every provider's streaming
//! reply: bytes, split anywhere, into the `data` of each event.
//!
//! Bytes are buffered (not strings) so a chunk may end inside a multibyte
//! character. Each event's JSON carries a `type` field, which is what
//! drives the readers; the `event:` line is not needed.

use serde_json::Value;

use super::types::ProviderError;

/// Splits a stream into its events.
#[derive(Debug, Default)]
pub struct SseFrames {
    /// Bytes of the line in progress.
    buf: Vec<u8>,
    /// `data:` lines of the event in progress.
    data: Vec<String>,
}

impl SseFrames {
    /// Feeds bytes and returns the JSON of the events they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>, ProviderError> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            events.extend(self.line(&line)?);
        }
        Ok(events)
    }

    /// Handles one line (without its terminator); a blank one ends an event.
    fn line(&mut self, line: &[u8]) -> Result<Option<Value>, ProviderError> {
        if line.is_empty() {
            if self.data.is_empty() {
                return Ok(None);
            }
            let payload = std::mem::take(&mut self.data).join("\n");
            // How the Chat Completions streams end; some servers send it
            // after other formats too.
            if payload == "[DONE]" {
                return Ok(None);
            }
            return serde_json::from_str(&payload)
                .map(Some)
                .map_err(|e| ProviderError::Protocol(format!("invalid event JSON: {e}")));
        }
        if line[0] == b':' {
            return Ok(None);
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
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_split_anywhere() {
        let stream = ": hi\r\nevent: x\r\ndata: {\"a\":\r\ndata: \"é\"}\r\n\r\ndata: {\"b\":2}\n\ndata: [DONE]\n\n"
            .as_bytes();
        for size in 1..stream.len() {
            let mut f = SseFrames::default();
            let mut got = Vec::new();
            for chunk in stream.chunks(size) {
                got.extend(f.push(chunk).unwrap());
            }
            assert_eq!(got, [json!({"a": "é"}), json!({"b": 2})], "{size}");
        }
    }

    #[test]
    fn garbage_is_an_error() {
        for bad in [&b"data: {nope\n\n"[..], b"data: \xff\n\n"] {
            assert!(matches!(
                SseFrames::default().push(bad),
                Err(ProviderError::Protocol(_))
            ));
        }
    }
}
