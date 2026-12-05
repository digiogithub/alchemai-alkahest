//! Inkling 2 Mini's output dialect: generated tokens to reasoning, text and tool calls.
//!
//! The model writes its turn with channel tokens:
//!
//! ```text
//! <|message_model|><|content_thinking|> ... <|end_message|>
//! <|message_model|><|content_text|> ... <|end_message|>
//! <|message_model|>NAME<|content_invoke_tool_json|>{"name":"NAME","args":{...}}<|end_message|>
//! <|message_model|>NAME<|content_invoke_tool_text|> ... <|end_message|>
//! <|content_model_end_sampling|>
//! ```
//!
//! Behaviour ported from Strata's `serve/inkling_dialect.py` `InklingDialect.feed_token` and
//! `_parse_tool_body` (MIT, copyright 2026 Niko1221 and the Strata contributors,
//! <https://github.com/Niko1221/Strata>). It is token-level: only a real special token (by id)
//! moves the state machine; the same text produced by ordinary BPE tokens is text. Hardening
//! kept from Strata: a quoted `<|end_message|>` inside thinking or text is confirmed as an end
//! only by the next structural token (#6675); `<|message_model|>` followed by prose without a
//! `<|content_*|>` token is flushed as text at a newline or after 128 characters (#6620);
//! `<|content_text|>` straight out of thinking closes the thinking.
//!
//! Where Strata renders a call as a `<tool_call>` JSON frame in the content stream, this
//! dialect emits a parsed [`ToolCall`] event.

use std::sync::LazyLock;

use regex::Regex;

use crate::error::Result;
use crate::json::Json;
use crate::special::ChannelTag;
use crate::tokenizer::{Detokenizer, InklingTokenizer};

/// A real tool-name header is short and on one line (Strata's `_MAX_HEADER_CHARS`).
const MAX_HEADER_CHARS: usize = 128;

/// What kind of message just ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// A `<|content_thinking|>` message.
    Thinking,
    /// A `<|content_text|>` (or `<|content_tool_error|>`) message, or text without a channel
    /// token.
    Text,
    /// A tool invocation.
    Tool,
}

/// The channel a tool call was written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolChannel {
    /// `<|content_invoke_tool_json|>`.
    Json,
    /// `<|content_invoke_tool_text|>`.
    Text,
    /// `<|content_xml|>`.
    Xml,
}

/// A parsed tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The tool's name.
    pub name: String,
    /// The arguments, always a JSON object.
    pub arguments: Json,
    /// The channel the call was written in.
    pub channel: ToolChannel,
    /// The output ended (length, stop) before the call's `<|end_message|>`.
    pub truncated: bool,
}

/// One piece of the model's output.
#[derive(Debug, Clone, PartialEq)]
pub enum DialectEvent {
    /// Hidden reasoning text (`reasoning_content`).
    Reasoning(String),
    /// Visible answer text.
    Text(String),
    /// A complete tool call.
    ToolCall(ToolCall),
    /// A message's end was confirmed.
    MessageEnd(MessageKind),
    /// `<|content_model_end_sampling|>` or `<|endoftext|>`: the model ended its turn.
    EndOfSampling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Header,
    Think,
    ThinkEnd,
    Text,
    TextEnd,
    ToolJson,
    ToolText(ToolChannel),
}

/// The streaming state machine. One per reply.
#[derive(Debug)]
pub struct InklingDialect {
    state: State,
    header: String,
    tool: String,
    end_ws: String,
    calls: usize,
}

impl Default for InklingDialect {
    fn default() -> Self {
        Self::new()
    }
}

impl InklingDialect {
    /// A dialect at the start of a reply. A prompt finished with `<|message_model|><|content_text|>`
    /// makes the model start directly with text, which this handles (the first text moves to the
    /// text state).
    pub fn new() -> Self {
        InklingDialect {
            state: State::Idle,
            header: String::new(),
            tool: String::new(),
            end_ws: String::new(),
            calls: 0,
        }
    }

    /// Tool calls emitted so far.
    pub fn calls(&self) -> usize {
        self.calls
    }

    /// Whether the model is inside a thinking message (for a thinking budget).
    pub fn in_thinking(&self) -> bool {
        matches!(self.state, State::Think | State::ThinkEnd)
    }

    /// Whether this is a clean point to close the thinking: not waiting to confirm a
    /// `<|end_message|>`.
    pub fn is_clean(&self) -> bool {
        self.state != State::ThinkEnd
    }

    /// Feed one token: `tag` when the token id is a channel token ([`ChannelTag::from_id`]),
    /// otherwise its decoded text in `text`.
    pub fn feed_token(&mut self, tag: Option<ChannelTag>, text: &str) -> Vec<DialectEvent> {
        match tag {
            Some(tag) => self.feed_tag(tag),
            None => self.feed_text(text),
        }
    }

    /// Feed decoded text of ordinary tokens (never structural, even when it spells a tag).
    pub fn feed_text(&mut self, text: &str) -> Vec<DialectEvent> {
        let mut out = Vec::new();
        self.emit(text, &mut out);
        out
    }

    /// Feed a channel token.
    pub fn feed_tag(&mut self, tag: ChannelTag) -> Vec<DialectEvent> {
        let mut out = Vec::new();
        if self.accepts(tag) {
            self.handle(tag, &mut out);
        } else {
            self.emit(tag.text(), &mut out);
        }
        out
    }

    /// End of the output (any reason): flush what is held. A tool call cut short is parsed as
    /// truncated; a held `<|end_message|>` is confirmed.
    pub fn finish(&mut self) -> Vec<DialectEvent> {
        let mut out = Vec::new();
        match self.state {
            State::Header if !self.header.is_empty() => {
                out.push(DialectEvent::Text(std::mem::take(&mut self.header)));
            }
            State::ToolJson | State::ToolText(_)
                if !self.tool.trim().is_empty() || !self.header.trim().is_empty() =>
            {
                self.emit_tool(true, &mut out);
            }
            State::ThinkEnd => out.push(DialectEvent::MessageEnd(MessageKind::Thinking)),
            State::TextEnd => out.push(DialectEvent::MessageEnd(MessageKind::Text)),
            _ => {}
        }
        self.header.clear();
        self.tool.clear();
        self.end_ws.clear();
        self.state = State::Idle;
        out
    }

    /// The channel tokens that act as structure in the current state; any other is text.
    fn accepts(&self, tag: ChannelTag) -> bool {
        use ChannelTag as T;
        match self.state {
            State::Idle | State::Header | State::ThinkEnd | State::TextEnd => true,
            State::Think => matches!(
                tag,
                T::EndMessage
                    | T::ContentText
                    | T::ContentToolError
                    | T::EndSampling
                    | T::EndOfText
            ),
            State::Text | State::ToolJson | State::ToolText(_) => {
                matches!(tag, T::EndMessage | T::EndSampling | T::EndOfText)
            }
        }
    }

    fn emit(&mut self, chunk: &str, out: &mut Vec<DialectEvent>) {
        if chunk.is_empty() {
            return;
        }
        match self.state {
            State::Think => out.push(DialectEvent::Reasoning(chunk.to_owned())),
            State::ThinkEnd => {
                // Only another structural token confirms the end: text means the
                // `<|end_message|>` was quoted inside the thinking.
                if chunk.trim().is_empty() {
                    self.end_ws.push_str(chunk);
                    return;
                }
                let ws = std::mem::take(&mut self.end_ws);
                out.push(DialectEvent::Reasoning(format!(
                    "{}{ws}{chunk}",
                    ChannelTag::EndMessage.text()
                )));
                self.state = State::Think;
            }
            State::TextEnd => {
                if chunk.trim().is_empty() {
                    self.end_ws.push_str(chunk);
                    return;
                }
                let ws = std::mem::take(&mut self.end_ws);
                out.push(DialectEvent::Text(format!(
                    "{}{ws}{chunk}",
                    ChannelTag::EndMessage.text()
                )));
                self.state = State::Text;
            }
            State::Idle => {
                out.push(DialectEvent::Text(chunk.to_owned()));
                if !chunk.trim().is_empty() {
                    self.state = State::Text;
                }
            }
            State::Text => out.push(DialectEvent::Text(chunk.to_owned())),
            State::Header => {
                self.header.push_str(chunk);
                // The model left out `<|content_text|>` and is writing prose (#6620).
                if self.header.contains('\n') || self.header.chars().count() > MAX_HEADER_CHARS {
                    out.push(DialectEvent::Text(std::mem::take(&mut self.header)));
                    self.state = State::Text;
                }
            }
            State::ToolJson | State::ToolText(_) => self.tool.push_str(chunk),
        }
    }

    fn emit_tool(&mut self, truncated: bool, out: &mut Vec<DialectEvent>) {
        let channel = match self.state {
            State::ToolText(c) => c,
            _ => ToolChannel::Json,
        };
        let header = std::mem::take(&mut self.header);
        let body = std::mem::take(&mut self.tool);
        match parse_tool_body(&header, &body, channel, truncated) {
            ToolBody::Call { name, arguments } => {
                self.calls += 1;
                out.push(DialectEvent::ToolCall(ToolCall {
                    name,
                    arguments,
                    channel,
                    truncated,
                }));
            }
            ToolBody::Text(text) if !text.is_empty() => out.push(DialectEvent::Text(text)),
            ToolBody::Text(_) => {}
        }
    }

    /// Close the current message (Strata's `_close_channel_typed`).
    fn close(&mut self, out: &mut Vec<DialectEvent>) {
        match self.state {
            State::ToolJson | State::ToolText(_) => {
                self.emit_tool(false, out);
                out.push(DialectEvent::MessageEnd(MessageKind::Tool));
            }
            State::Header => {
                if !self.header.is_empty() {
                    out.push(DialectEvent::Text(std::mem::take(&mut self.header)));
                    out.push(DialectEvent::MessageEnd(MessageKind::Text));
                }
            }
            State::Think | State::ThinkEnd => {
                self.end_ws.clear();
                out.push(DialectEvent::MessageEnd(MessageKind::Thinking));
            }
            State::Text | State::TextEnd => {
                self.end_ws.clear();
                out.push(DialectEvent::MessageEnd(MessageKind::Text));
            }
            State::Idle => {}
        }
    }

    fn handle(&mut self, tag: ChannelTag, out: &mut Vec<DialectEvent>) {
        use ChannelTag as T;
        match tag {
            T::EndSampling | T::EndOfText => {
                self.close(out);
                self.state = State::Idle;
                out.push(DialectEvent::EndOfSampling);
            }
            T::EndMessage => match self.state {
                State::Think => {
                    self.end_ws.clear();
                    self.state = State::ThinkEnd;
                }
                State::ThinkEnd => {
                    // A quoted end followed by the real one: the first is thinking text.
                    let ws = std::mem::take(&mut self.end_ws);
                    out.push(DialectEvent::Reasoning(format!(
                        "{}{ws}",
                        T::EndMessage.text()
                    )));
                }
                State::Text => {
                    self.end_ws.clear();
                    self.state = State::TextEnd;
                }
                State::TextEnd => {
                    let ws = std::mem::take(&mut self.end_ws);
                    out.push(DialectEvent::Text(format!("{}{ws}", T::EndMessage.text())));
                }
                _ => {
                    self.close(out);
                    self.state = State::Idle;
                }
            },
            T::MessageModel => {
                self.close(out);
                self.state = State::Header;
                self.header.clear();
            }
            T::ContentThinking => {
                self.close(out);
                self.header.clear();
                self.state = State::Think;
            }
            T::ContentText | T::ContentToolError => {
                if matches!(self.state, State::Think | State::ThinkEnd | State::TextEnd) {
                    self.close(out);
                }
                self.header.clear();
                self.state = State::Text;
            }
            T::ContentInvokeToolJson => {
                if matches!(self.state, State::Think | State::ThinkEnd | State::TextEnd) {
                    self.close(out);
                }
                self.state = State::ToolJson;
                self.tool.clear();
            }
            T::ContentInvokeToolText | T::ContentXml => {
                if matches!(self.state, State::Think | State::ThinkEnd | State::TextEnd) {
                    self.close(out);
                }
                self.state = State::ToolText(if tag == T::ContentXml {
                    ToolChannel::Xml
                } else {
                    ToolChannel::Text
                });
                self.tool.clear();
            }
        }
    }
}

/// What a tool message's body turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolBody {
    /// A call.
    Call {
        /// The tool's name.
        name: String,
        /// The arguments object.
        arguments: Json,
    },
    /// Not a call: text to show as the answer.
    Text(String),
}

static INVOKE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?s)<(?:tool_call|invoke)\b[^>]*\bname=["']([^"']+)["'][^>]*>(.*?)</(?:tool_call|invoke)>"#).ok()
});
static PARAM_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?s)<(?:param|parameter)\b[^>]*\bname=["']([^"']+)["'][^>]*>(.*?)</(?:param|parameter)>"#).ok()
});
static FUNCTION_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)<function=([^>\n]+)>(.*?)(?:</function>|$)").ok());
static FN_PARAM_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)<parameter=([^>\n]+)>(.*?)</parameter>").ok());

/// Parse a tool message body leniently (Strata's `_parse_tool_body`). `header` is the text
/// between `<|message_model|>` and the channel token (the tool name the model wrote).
///
/// JSON channel: `{"name", "args"}` (or `"arguments"`, or the other keys as the arguments);
/// trailing garbage is cut back to the outermost braces; string arguments are parsed; a
/// non-object becomes `{"value": ...}`. When nothing parses: truncated prose is text, else a
/// call named after the header with `{"raw": body}`. Text and XML channels: a JSON object, a
/// `<function=NAME><parameter=K>V</parameter></function>` block, a
/// `<tool_call name="..."><param name="...">` / `<invoke>` block, else a call named after the
/// header with `{"input": body}`.
pub fn parse_tool_body(
    header: &str,
    body: &str,
    channel: ToolChannel,
    truncated: bool,
) -> ToolBody {
    let raw = body.trim();
    let fallback = header.trim();
    let call = |name: &str, arguments: Json| ToolBody::Call {
        name: name.to_owned(),
        arguments,
    };
    if channel == ToolChannel::Json {
        let obj = Json::parse(raw).ok().or_else(|| {
            let start = raw.find('{')?;
            let end = raw.rfind('}')?;
            (end > start)
                .then(|| Json::parse(&raw[start..=end]).ok())
                .flatten()
        });
        if let Some(obj @ Json::Object(_)) = &obj {
            let name = name_of(obj, fallback);
            let mut args = if obj.has("args") {
                obj.get("args").cloned().unwrap_or_default()
            } else {
                obj.get("arguments").cloned().unwrap_or_default()
            };
            if args == Json::Null {
                args = match obj {
                    Json::Object(pairs) if obj.has("name") => {
                        Json::Object(pairs.iter().filter(|(k, _)| k != "name").cloned().collect())
                    }
                    _ => Json::Object(Vec::new()),
                };
            }
            if let Json::String(s) = &args {
                args = match Json::parse(s) {
                    Ok(parsed @ Json::Object(_)) => parsed,
                    Ok(_) => args.clone(),
                    Err(_) => Json::object([("raw", Json::from(s.as_str()))]),
                };
            }
            if !args.is_object() {
                args = Json::object([("value", args)]);
            }
            if !name.is_empty() {
                return call(&name, args);
            }
        }
        if truncated && !raw.is_empty() && !raw.starts_with('{') {
            return ToolBody::Text(raw.to_owned());
        }
        if !fallback.is_empty() {
            let args = if raw.is_empty() {
                Json::Object(Vec::new())
            } else {
                Json::object([("raw", Json::from(raw))])
            };
            return call(fallback, args);
        }
        return ToolBody::Text(raw.to_owned());
    }

    if raw.starts_with('{')
        && let Ok(obj @ Json::Object(_)) = Json::parse(raw)
    {
        let name = name_of(&obj, fallback);
        let args = if obj.has("args") {
            obj.get("args").cloned().unwrap_or_default()
        } else {
            obj.get("arguments")
                .cloned()
                .unwrap_or_else(|| Json::Object(Vec::new()))
        };
        if !name.is_empty() && args.is_object() {
            return call(&name, args);
        }
    }
    if raw.contains("<function=")
        && let Some(re) = FUNCTION_RE.as_ref()
        && let Some(m) = re.captures(raw)
    {
        let name = m.get(1).map_or("", |g| g.as_str()).trim();
        let inner = m.get(2).map_or("", |g| g.as_str());
        let params = FN_PARAM_RE.as_ref().map_or_else(Vec::new, |p| {
            p.captures_iter(inner)
                .map(|pm| {
                    let key = pm.get(1).map_or("", |g| g.as_str()).trim().to_owned();
                    let value = pm.get(2).map_or("", |g| g.as_str());
                    let value = value.strip_prefix('\n').unwrap_or(value);
                    let value = value.strip_suffix('\n').unwrap_or(value);
                    (key, Json::from(value))
                })
                .collect()
        });
        if !name.is_empty() {
            return call(name, Json::object(params));
        }
    }
    if (raw.contains("<tool_call") || raw.contains("<invoke"))
        && let Some(re) = INVOKE_RE.as_ref()
        && let Some(m) = re.captures(raw)
    {
        let name = m.get(1).map_or("", |g| g.as_str()).trim();
        let inner = m.get(2).map_or("", |g| g.as_str());
        let params = PARAM_RE.as_ref().map_or_else(Vec::new, |p| {
            p.captures_iter(inner)
                .map(|pm| {
                    (
                        pm.get(1).map_or("", |g| g.as_str()).trim().to_owned(),
                        Json::from(pm.get(2).map_or("", |g| g.as_str())),
                    )
                })
                .collect()
        });
        if !name.is_empty() {
            return call(name, Json::object(params));
        }
    }
    if !fallback.is_empty() {
        let args = if raw.is_empty() {
            Json::Object(Vec::new())
        } else {
            Json::object([("input", Json::from(raw))])
        };
        return call(fallback, args);
    }
    ToolBody::Text(raw.to_owned())
}

/// `str(obj.get("name") or fallback).strip()`.
fn name_of(obj: &Json, fallback: &str) -> String {
    match obj.get("name") {
        Some(v) if v.is_truthy() => match v {
            Json::String(s) => s.trim().to_owned(),
            Json::Bool(true) => "True".to_owned(),
            other => other.to_string().trim().to_owned(),
        },
        _ => fallback.trim().to_owned(),
    }
}

/// Detokenizer plus dialect: generated token ids in, events out.
#[derive(Debug)]
pub struct InklingStream<'a> {
    detok: Detokenizer<'a>,
    dialect: InklingDialect,
}

impl<'a> InklingStream<'a> {
    /// A stream for one reply.
    pub fn new(tokenizer: &'a InklingTokenizer) -> Self {
        InklingStream {
            detok: tokenizer.detokenizer(),
            dialect: InklingDialect::new(),
        }
    }

    /// The dialect's state (thinking, clean point, calls so far).
    pub fn dialect(&self) -> &InklingDialect {
        &self.dialect
    }

    /// Feed one generated token id.
    pub fn push(&mut self, id: u32) -> Result<Vec<DialectEvent>> {
        if let Some(tag) = ChannelTag::from_id(id) {
            // A character cut short by a channel token: its bytes become U+FFFD as text first,
            // so the tag is still recognised (Strata glues them onto the tag's text instead).
            let mut out = Vec::new();
            let held = self.detok.flush();
            if !held.is_empty() {
                out.extend(self.dialect.feed_text(&held));
            }
            out.extend(self.dialect.feed_tag(tag));
            return Ok(out);
        }
        let text = self.detok.push(id)?;
        Ok(self.dialect.feed_text(&text))
    }

    /// End of the output: held bytes and held dialect state are flushed.
    pub fn finish(&mut self) -> Vec<DialectEvent> {
        let mut out = Vec::new();
        let held = self.detok.flush();
        if !held.is_empty() {
            out.extend(self.dialect.feed_text(&held));
        }
        out.extend(self.dialect.finish());
        out
    }
}
