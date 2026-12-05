//! Generated token ids to OpenAI deltas, and the llama-server response shapes.
//!
//! The shapes follow llama-server's `/v1/chat/completions`, which Alkahest's OpenAI proxy,
//! Anthropic translator, Responses translator and Ollama chat translation already read:
//! `choices[0].delta` (stream) or `choices[0].message` with `content`, `reasoning_content` and
//! `tool_calls`; `finish_reason` `stop` / `length` / `tool_calls`; `usage`; and `timings`
//! (`cache_n`, `prompt_n`, `prompt_ms`, `predicted_n`, `predicted_ms` and the per-token and
//! per-second values).

use std::time::Instant;

use alkahest_strata::{DoneStats, FinishReason};
use alkahest_strata_front::{DialectEvent, InklingStream, InklingTokenizer};
use serde_json::{Map, Value, json};

/// One piece of a reply, in output order.
#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    /// Reasoning text (`reasoning_content`).
    Reasoning(String),
    /// Answer text (`content`).
    Content(String),
    /// A complete tool call.
    ToolCall(ToolCallOut),
}

/// A tool call in OpenAI's shape, the arguments a JSON string.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallOut {
    /// Position among the reply's tool calls.
    pub index: usize,
    /// `call_<random>`.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Arguments as compact JSON text, key order as the model wrote it.
    pub arguments: String,
}

impl ToolCallOut {
    /// `{"index", "id", "type": "function", "function": {"name", "arguments"}}`.
    pub fn to_json(&self) -> Value {
        json!({
            "index": self.index,
            "id": self.id,
            "type": "function",
            "function": {"name": self.name, "arguments": self.arguments},
        })
    }
}

/// Detokenizer plus dialect for one reply: token ids in, [`Delta`]s out.
#[derive(Debug)]
pub struct ReplyDecoder<'a> {
    stream: InklingStream<'a>,
    calls: usize,
}

impl<'a> ReplyDecoder<'a> {
    /// A decoder at the start of a reply.
    pub fn new(tokenizer: &'a InklingTokenizer) -> Self {
        Self {
            stream: InklingStream::new(tokenizer),
            calls: 0,
        }
    }

    /// Feeds one generated token id. An id outside the vocabulary is logged and skipped.
    pub fn push(&mut self, id: i32) -> Vec<Delta> {
        let Ok(id) = u32::try_from(id) else {
            tracing::warn!(id, "engine produced a negative token id");
            return Vec::new();
        };
        match self.stream.push(id) {
            Ok(events) => self.map(events),
            Err(e) => {
                tracing::warn!(id, error = %e, "cannot decode a generated token");
                Vec::new()
            }
        }
    }

    /// End of the output: what the detokenizer and the dialect still hold.
    pub fn finish(&mut self) -> Vec<Delta> {
        let events = self.stream.finish();
        self.map(events)
    }

    fn map(&mut self, events: Vec<DialectEvent>) -> Vec<Delta> {
        let mut out = Vec::new();
        for ev in events {
            match ev {
                DialectEvent::Reasoning(s) if !s.is_empty() => out.push(Delta::Reasoning(s)),
                DialectEvent::Text(s) if !s.is_empty() => out.push(Delta::Content(s)),
                DialectEvent::ToolCall(call) => {
                    let arguments =
                        serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".to_owned());
                    out.push(Delta::ToolCall(ToolCallOut {
                        index: self.calls,
                        id: format!("call_{:016x}", rand::random::<u64>()),
                        name: call.name,
                        arguments,
                    }));
                    self.calls += 1;
                }
                _ => {}
            }
        }
        out
    }
}

/// The whole reply of a non-streamed request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplyText {
    /// Answer text.
    pub content: String,
    /// Reasoning text.
    pub reasoning: String,
    /// Tool calls.
    pub tool_calls: Vec<ToolCallOut>,
}

impl ReplyText {
    /// Appends a delta.
    pub fn push(&mut self, d: Delta) {
        match d {
            Delta::Reasoning(s) => self.reasoning.push_str(&s),
            Delta::Content(s) => self.content.push_str(&s),
            Delta::ToolCall(c) => self.tool_calls.push(c),
        }
    }

    /// The `choices[0].message` object. `content` is `null` when the reply is only tool calls,
    /// as in OpenAI; `reasoning_content` is present only when the model reasoned.
    pub fn message(&self) -> Value {
        let mut m = Map::new();
        m.insert("role".into(), json!("assistant"));
        m.insert(
            "content".into(),
            if self.content.is_empty() && !self.tool_calls.is_empty() {
                Value::Null
            } else {
                json!(self.content)
            },
        );
        if !self.reasoning.is_empty() {
            m.insert("reasoning_content".into(), json!(self.reasoning));
        }
        if !self.tool_calls.is_empty() {
            m.insert(
                "tool_calls".into(),
                Value::Array(self.tool_calls.iter().map(ToolCallOut::to_json).collect()),
            );
        }
        Value::Object(m)
    }
}

/// The chunk delta object of one [`Delta`].
pub fn delta_json(d: &Delta) -> Value {
    match d {
        Delta::Reasoning(s) => json!({"reasoning_content": s}),
        Delta::Content(s) => json!({"content": s}),
        Delta::ToolCall(c) => json!({"tool_calls": [c.to_json()]}),
    }
}

/// llama-server's per-request `timings`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Timings {
    /// Prompt tokens served from the engine's caches (DONE `reused`, `RESUME`).
    pub cache_n: u64,
    /// Prompt tokens evaluated.
    pub prompt_n: u64,
    /// Milliseconds spent on the prompt.
    pub prompt_ms: f64,
    /// Tokens generated.
    pub predicted_n: u64,
    /// Milliseconds spent generating.
    pub predicted_ms: f64,
    /// Draft tokens offered, when the engine drafts.
    pub draft_n: Option<u64>,
    /// Draft tokens accepted, when the engine drafts.
    pub draft_n_accepted: Option<u64>,
}

impl Timings {
    /// The timings of a finished request. `prompt_len` is the prompt the bridge sent, used
    /// when the engine reports no prompt count.
    pub fn from_done(done: &DoneStats, prompt_len: usize) -> Self {
        let prompt_total = if done.prompt_tokens > 0 {
            u64::from(done.prompt_tokens)
        } else {
            prompt_len as u64
        };
        let cache_n = done.reused.unwrap_or(0).min(prompt_total);
        let drafting = done.drafts_offered.is_some_and(|n| n > 0);
        Self {
            cache_n,
            prompt_n: prompt_total - cache_n,
            prompt_ms: finite(done.prompt_ms),
            predicted_n: u64::from(done.generated),
            predicted_ms: finite(done.decode_ms),
            draft_n: done.drafts_offered.filter(|_| drafting),
            draft_n_accepted: done.drafts_accepted.filter(|_| drafting),
        }
    }

    /// Prompt tokens including cached ones.
    pub fn prompt_total(&self) -> u64 {
        self.prompt_n + self.cache_n
    }

    /// The JSON object.
    pub fn to_json(&self) -> Value {
        let mut t = json!({
            "cache_n": self.cache_n,
            "prompt_n": self.prompt_n,
            "prompt_ms": self.prompt_ms,
            "prompt_per_token_ms": per_token(self.prompt_ms, self.prompt_n),
            "prompt_per_second": per_second(self.prompt_n, self.prompt_ms),
            "predicted_n": self.predicted_n,
            "predicted_ms": self.predicted_ms,
            "predicted_per_token_ms": per_token(self.predicted_ms, self.predicted_n),
            "predicted_per_second": per_second(self.predicted_n, self.predicted_ms),
        });
        if let (Some(n), Some(a)) = (self.draft_n, self.draft_n_accepted) {
            t["draft_n"] = json!(n);
            t["draft_n_accepted"] = json!(a);
        }
        t
    }
}

fn finite(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

fn per_token(ms: f64, n: u64) -> f64 {
    if n == 0 { 0.0 } else { ms / n as f64 }
}

fn per_second(n: u64, ms: f64) -> f64 {
    if ms <= 0.0 {
        0.0
    } else {
        n as f64 * 1000.0 / ms
    }
}

/// Running timings of a request in flight, for `timings_per_token` chunks.
#[derive(Debug, Clone)]
pub struct Progress {
    prompt_len: usize,
    sent: Instant,
    first_token: Option<Instant>,
    cache_n: u64,
    prompt_ms: Option<f64>,
    generated: u64,
}

impl Progress {
    /// A request whose `GEN` (with `prompt_len` ids) was just sent.
    pub fn new(prompt_len: usize) -> Self {
        Self {
            prompt_len,
            sent: Instant::now(),
            first_token: None,
            cache_n: 0,
            prompt_ms: None,
            generated: 0,
        }
    }

    /// `RESUME n`.
    pub fn resume(&mut self, n: u32) {
        self.cache_n = u64::from(n).min(self.prompt_len as u64);
    }

    /// A `PP` line's prompt milliseconds.
    pub fn prompt_progress(&mut self, ms: f64) {
        self.prompt_ms = Some(finite(ms));
    }

    /// One more generated token.
    pub fn token(&mut self) {
        if self.first_token.is_none() {
            self.first_token = Some(Instant::now());
        }
        self.generated += 1;
    }

    /// The timings so far.
    pub fn snapshot(&self) -> Timings {
        let prompt_ms = self.prompt_ms.unwrap_or_else(|| {
            self.first_token
                .unwrap_or_else(Instant::now)
                .duration_since(self.sent)
                .as_secs_f64()
                * 1000.0
        });
        let predicted_ms = self
            .first_token
            .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
        Timings {
            cache_n: self.cache_n,
            prompt_n: self.prompt_len as u64 - self.cache_n,
            prompt_ms,
            predicted_n: self.generated,
            predicted_ms,
            draft_n: None,
            draft_n_accepted: None,
        }
    }
}

/// OpenAI's `finish_reason` for an engine finish: `length` when the token limit (or the
/// context) cut the reply, `tool_calls` when it ended with tool calls, `stop` otherwise.
pub fn finish_reason(reason: &FinishReason, tool_calls: bool) -> &'static str {
    match reason {
        FinishReason::Length => "length",
        _ if tool_calls => "tool_calls",
        _ => "stop",
    }
}

/// `{"prompt_tokens", "completion_tokens", "total_tokens"}`.
pub fn usage_json(t: &Timings) -> Value {
    let p = t.prompt_total();
    json!({"prompt_tokens": p, "completion_tokens": t.predicted_n, "total_tokens": p + t.predicted_n})
}

/// Identity of one response, repeated in each chunk.
#[derive(Debug, Clone)]
pub struct ResponseMeta {
    /// `chatcmpl-<random>`.
    pub id: String,
    /// Unix seconds.
    pub created: u64,
    /// The model alias.
    pub model: String,
}

impl ResponseMeta {
    /// A new response id for `model`.
    pub fn new(model: &str) -> Self {
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            id: format!(
                "chatcmpl-{:016x}{:08x}",
                rand::random::<u64>(),
                rand::random::<u32>()
            ),
            created,
            model: model.to_owned(),
        }
    }

    /// A `chat.completion.chunk` with one choice.
    pub fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "system_fingerprint": crate::FINGERPRINT,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        })
    }

    /// The last chunk of `stream_options.include_usage`: no choices, `usage` and `timings`.
    pub fn usage_chunk(&self, t: &Timings) -> Value {
        json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "system_fingerprint": crate::FINGERPRINT,
            "choices": [],
            "usage": usage_json(t),
            "timings": t.to_json(),
        })
    }

    /// A non-streamed `chat.completion`.
    pub fn completion(&self, reply: &ReplyText, finish: &str, t: &Timings) -> Value {
        json!({
            "id": self.id,
            "object": "chat.completion",
            "created": self.created,
            "model": self.model,
            "system_fingerprint": crate::FINGERPRINT,
            "choices": [{"index": 0, "message": reply.message(), "finish_reason": finish}],
            "usage": usage_json(t),
            "timings": t.to_json(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(line: &str) -> DoneStats {
        match alkahest_strata::Event::parse(line) {
            alkahest_strata::Event::Done(d) => d,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn timings_from_done() {
        let t = Timings::from_done(&done("DONE 412 5120 2031.0 9120.5 stop 233 301 3812"), 1);
        assert_eq!(t.cache_n, 3812);
        assert_eq!(t.prompt_n, 5120 - 3812);
        assert_eq!(t.prompt_total(), 5120);
        assert_eq!(t.predicted_n, 412);
        assert_eq!(t.draft_n, Some(301));
        assert_eq!(t.draft_n_accepted, Some(233));
        let j = t.to_json();
        assert!(
            (j["predicted_per_second"].as_f64().unwrap() - 412.0 * 1000.0 / 9120.5).abs() < 1e-9
        );
        assert_eq!(usage_json(&t)["total_tokens"], json!(5120 + 412));
        let t = Timings::from_done(&done("DONE 3 0 0.0 0.0 length 0 0 0"), 9);
        assert_eq!(t.prompt_n, 9);
        assert_eq!(t.to_json()["predicted_per_second"], json!(0.0));
        assert!(t.to_json().get("draft_n").is_none());
    }

    #[test]
    fn finish_reasons() {
        assert_eq!(finish_reason(&FinishReason::Length, true), "length");
        assert_eq!(finish_reason(&FinishReason::Stop, true), "tool_calls");
        assert_eq!(finish_reason(&FinishReason::Stop, false), "stop");
        assert_eq!(finish_reason(&FinishReason::Cancel, false), "stop");
    }

    #[test]
    fn message_shape() {
        let mut r = ReplyText::default();
        r.push(Delta::ToolCall(ToolCallOut {
            index: 0,
            id: "call_1".into(),
            name: "f".into(),
            arguments: "{}".into(),
        }));
        let m = r.message();
        assert_eq!(m["content"], Value::Null);
        assert_eq!(m["tool_calls"][0]["function"]["name"], json!("f"));
        assert!(m.get("reasoning_content").is_none());
    }
}
