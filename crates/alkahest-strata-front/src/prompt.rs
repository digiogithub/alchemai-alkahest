//! Inkling 2 Mini prompt building: thinking levels, message preparation, template call and
//! prompt finishing.
//!
//! Behaviour ported from Strata's `serve/inkling_dialect.py` (`EFFORT_LEVEL`, `normalize_effort`,
//! `effort_of`, `template_kwargs`, `prepare_messages`, `_mark_forced_thinking`, `finish_prompt`,
//! `force_text`), `serve/frontend.py` (`ChatTemplate.render`, `mark_think_literals`,
//! `unmark_think_literals`, `literal_tags`) and `serve/server.py` (`Service.render_prompt`,
//! `Service.encode_prompt`) (MIT, copyright 2026 Niko1221 and the Strata contributors,
//! <https://github.com/Niko1221/Strata>).
//!
//! [`render_prompt`] is the whole path of a request: special token texts inside messages are
//! marked so they stay text, the thinking level is resolved, messages are prepared, the template
//! renders, the prompt is finished for the level and the tools, and the marks come back as
//! literal spans for [`crate::InklingTokenizer::encode_prompt`].

use std::ops::Range;

use crate::error::{FrontError, Result};
use crate::json::{DumpOptions, Json, py_dumps};
use crate::special::{
    CONTENT_INVOKE_TOOL_JSON, CONTENT_INVOKE_TOOL_TEXT, CONTENT_TEXT, CONTENT_THINKING,
    END_MESSAGE, KNOWN, MESSAGE_MODEL,
};
use crate::template::ChatTemplate;

/// A thinking level by name, as the Inkling template knows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EffortWord {
    /// Level 0: no thinking.
    None,
    /// 0.1.
    Minimal,
    /// 0.2 (Strata's default).
    Low,
    /// 0.7.
    Medium,
    /// 0.9.
    High,
    /// 0.99.
    Xhigh,
    /// 0.99.
    Max,
}

impl EffortWord {
    /// The word the template reads.
    pub fn as_str(self) -> &'static str {
        match self {
            EffortWord::None => "none",
            EffortWord::Minimal => "minimal",
            EffortWord::Low => "low",
            EffortWord::Medium => "medium",
            EffortWord::High => "high",
            EffortWord::Xhigh => "xhigh",
            EffortWord::Max => "max",
        }
    }

    /// The level number (the template's `effort_map`).
    pub fn level(self) -> f64 {
        match self {
            EffortWord::None => 0.0,
            EffortWord::Minimal => 0.1,
            EffortWord::Low => 0.2,
            EffortWord::Medium => 0.7,
            EffortWord::High => 0.9,
            EffortWord::Xhigh | EffortWord::Max => 0.99,
        }
    }

    /// The word for a client's spelling (Strata's `EFFORT` table: `off`, `disabled`, `med`,
    /// `auto`, `maximum`, ...), case and surrounding space ignored.
    pub fn from_alias(text: &str) -> Option<EffortWord> {
        Some(match text.trim().to_lowercase().as_str() {
            "none" | "off" | "no_think" | "disabled" | "false" | "0" | "0.0" => EffortWord::None,
            "minimal" | "min" => EffortWord::Minimal,
            "low" => EffortWord::Low,
            "medium" | "med" => EffortWord::Medium,
            "high" | "auto" | "default" => EffortWord::High,
            "xhigh" => EffortWord::Xhigh,
            "max" | "maximum" => EffortWord::Max,
            _ => return None,
        })
    }
}

/// The thinking level a request resolves to: a word or a number in `(0, 0.99]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Effort {
    /// A named level.
    Word(EffortWord),
    /// A number in `(0, 0.99]`, passed to the template as it is.
    Number(f64),
}

impl Effort {
    /// The level number.
    pub fn level(self) -> f64 {
        match self {
            Effort::Word(w) => w.level(),
            Effort::Number(n) => n,
        }
    }

    /// Whether the model thinks at this level (above 0).
    pub fn thinking(self) -> bool {
        self.level() > 0.0
    }

    /// The template's `reasoning_effort` value.
    pub fn to_json(self) -> Json {
        match self {
            Effort::Word(w) => Json::from(w.as_str()),
            Effort::Number(n) => Json::from(n),
        }
    }
}

/// A client's `reasoning_effort` to the template's level (Strata's `normalize_effort`):
/// missing, `null`, `""` or `true` give `default`; `false` is `none`; a number at or below 0 is
/// `none`, above 0.99 is `max`, otherwise passes through; a string is looked up in the alias
/// table, then read as a number.
pub fn normalize_effort(value: Option<&Json>, default: EffortWord) -> Result<Effort> {
    let invalid = |v: &Json| FrontError::InvalidEffort(v.to_string());
    match value {
        None | Some(Json::Null) | Some(Json::Bool(true)) => Ok(Effort::Word(default)),
        Some(Json::Bool(false)) => Ok(Effort::Word(EffortWord::None)),
        Some(Json::String(s)) if s.trim().is_empty() => Ok(Effort::Word(default)),
        Some(Json::Number(n)) => match n.as_f64() {
            Some(f) => effort_number(f).ok_or_else(|| invalid(&Json::Number(n.clone()))),
            None => Err(invalid(&Json::Number(n.clone()))),
        },
        Some(v @ Json::String(s)) => {
            if let Some(word) = EffortWord::from_alias(s) {
                return Ok(Effort::Word(word));
            }
            let key = s.trim().to_lowercase();
            key.parse::<f64>()
                .ok()
                .and_then(effort_number)
                .ok_or_else(|| invalid(v))
        }
        Some(other) => Err(invalid(other)),
    }
}

/// A numeric effort; `None` for NaN (Python would pass `nan` to the template and render
/// `Thinking effort level: nan`; refusing it is the one intentional difference).
fn effort_number(f: f64) -> Option<Effort> {
    if f.is_nan() {
        None
    } else if f <= 0.0 {
        Some(Effort::Word(EffortWord::None))
    } else if f > 0.99 {
        Some(Effort::Word(EffortWord::Max))
    } else {
        Some(Effort::Number(f))
    }
}

/// The level a request asks for (Strata's `effort_of`): `enable_thinking: false` is level 0,
/// whatever `reasoning_effort` says.
pub fn effort_of(
    reasoning_effort: Option<&Json>,
    enable_thinking: Option<bool>,
    default: EffortWord,
) -> Result<Effort> {
    if enable_thinking == Some(false) {
        return Ok(Effort::Word(EffortWord::None));
    }
    normalize_effort(reasoning_effort, default)
}

/// The marker put in `reasoning_content` of earlier assistant turns so the template writes the
/// empty thinking turn the model actually saw; [`finish_prompt`] removes it.
pub const EMPTY_THINK_MARK: &str = "\u{e000}strata-inkling-empty-thinking\u{e001}";

/// The empty thinking turn [`finish_prompt`] appends with tools at level 0.
pub const EMPTY_THINKING_TURN: &str = "<|message_model|><|content_thinking|><|end_message|>";

/// Canonicalise assistant tool calls (Strata's `prepare_messages`): `function.arguments` given
/// as a JSON string becomes the parsed object (a non-object becomes `{"value": ...}`, invalid
/// JSON `{"raw": "..."}`, a blank string or a missing / null value `{}`), so the template never
/// raises "tool call arguments must be a parsed object". With `has_tools` and no `thinking`,
/// earlier assistant turns also get the empty-thinking marker (see [`mark_forced_thinking`]).
/// The input is not modified.
pub fn prepare_messages(messages: &[Json], has_tools: bool, thinking: bool) -> Vec<Json> {
    let out: Vec<Json> = messages.iter().map(canonical_tool_calls).collect();
    if has_tools && !thinking {
        mark_forced_thinking(out)
    } else {
        out
    }
}

fn canonical_tool_calls(m: &Json) -> Json {
    let Some(Json::Array(calls)) = m.get("tool_calls").filter(|c| c.is_truthy()) else {
        return m.clone();
    };
    let mut changed = false;
    let mut new_calls = Vec::with_capacity(calls.len());
    for tc in calls {
        let Some(func) = tc.get("function").filter(|f| f.is_object()) else {
            new_calls.push(tc.clone());
            continue;
        };
        let mut func = func.clone();
        match func.get("arguments") {
            Some(Json::String(args)) => {
                changed = true;
                let parsed = if args.trim().is_empty() {
                    Json::Object(Vec::new())
                } else {
                    match Json::parse(args) {
                        Ok(v @ Json::Object(_)) => v,
                        Ok(v) => Json::object([("value", v)]),
                        Err(_) => Json::object([("raw", Json::from(args.as_str()))]),
                    }
                };
                func.insert("arguments", parsed);
            }
            None | Some(Json::Null) => {
                changed = true;
                func.insert("arguments", Json::Object(Vec::new()));
            }
            Some(_) => {}
        }
        let mut tc = tc.clone();
        tc.insert("function", func);
        new_calls.push(tc);
    }
    if !changed {
        return m.clone();
    }
    let mut m = m.clone();
    m.insert("tool_calls", Json::Array(new_calls));
    m
}

/// Strata's `_mark_forced_thinking`: with tools at level 0 every prompt ends with an empty
/// thinking turn, but the template writes a thinking turn only for a non-empty
/// `reasoning_content`, so without help the next prompt would stop matching the previous one
/// right before the model's answer and the engine would re-read the conversation. Each earlier
/// assistant turn without thinking of its own gets [`EMPTY_THINK_MARK`] as `reasoning_content`.
/// Left alone: the last message (a prefilled reply), a named assistant, an assistant turn with
/// neither text nor tool calls, and everything when a message already contains the marker.
pub fn mark_forced_thinking(messages: Vec<Json>) -> Vec<Json> {
    if messages.is_empty() || messages.iter().any(|m| m.contains_text(EMPTY_THINK_MARK)) {
        return messages;
    }
    let last = messages.len() - 1;
    messages
        .into_iter()
        .enumerate()
        .map(|(i, mut m)| {
            let wants = i != last
                && m.is_object()
                && m.get("role").and_then(Json::as_str) == Some("assistant")
                && !m.get("reasoning_content").is_some_and(Json::is_truthy)
                && !m.get("name").is_some_and(Json::is_truthy)
                && (m.get("tool_calls").is_some_and(Json::is_truthy)
                    || m.get("content").is_some_and(Json::is_truthy));
            if wants {
                m.insert("reasoning_content", Json::from(EMPTY_THINK_MARK));
            }
            m
        })
        .collect()
}

/// Finish a rendered prompt for the level (Strata's `finish_prompt`). The template ends at the
/// last `<|end_message|>` with no model opener, so at level 0 the model would still open a
/// thinking turn:
/// - no tools: append `<|message_model|><|content_text|>` (the answer starts as visible text);
/// - tools: append the empty thinking turn [`EMPTY_THINKING_TURN`] (the model then picks text
///   or a call);
/// - `thinking` (level above 0) or `forced` (a forced call opener follows): nothing.
///
/// The empty-thinking marker is always removed. Idempotent.
pub fn finish_prompt(prompt: &str, has_tools: bool, forced: bool, thinking: bool) -> String {
    let prompt = prompt.replace(EMPTY_THINK_MARK, "");
    if prompt.is_empty() || forced || thinking {
        return prompt;
    }
    if [
        CONTENT_TEXT,
        CONTENT_INVOKE_TOOL_JSON,
        CONTENT_INVOKE_TOOL_TEXT,
        EMPTY_THINKING_TURN,
    ]
    .iter()
    .any(|end| prompt.ends_with(end))
    {
        return prompt;
    }
    if prompt.ends_with(MESSAGE_MODEL) {
        let tail = if has_tools {
            format!("{CONTENT_THINKING}{END_MESSAGE}")
        } else {
            CONTENT_TEXT.to_owned()
        };
        return prompt + &tail;
    }
    if has_tools {
        prompt + EMPTY_THINKING_TURN
    } else {
        format!("{prompt}{MESSAGE_MODEL}{CONTENT_TEXT}")
    }
}

/// The opener that forces a tool call (Strata's `force_text` for Inkling): with a tool name,
/// `<|message_model|>NAME<|content_invoke_tool_json|>{"name":"NAME","args":` (the name as
/// Python's `json.dumps` writes it, ASCII-escaped); without one, `<|message_model|>`. Strata's
/// server appends it after the normally finished prompt (with tools at level 0, after the empty
/// thinking turn), so the next request's history, which renders the call in full, extends it.
pub fn forced_call_opener(name: Option<&str>) -> String {
    match name.filter(|n| !n.is_empty()) {
        Some(name) => {
            let quoted = py_dumps(
                &minijinja::Value::from(name),
                &DumpOptions {
                    ensure_ascii: true,
                    ..DumpOptions::default()
                },
            )
            .unwrap_or_else(|_| format!("\"{name}\""));
            format!("{MESSAGE_MODEL}{name}{CONTENT_INVOKE_TOOL_JSON}{{\"name\":{quoted},\"args\":")
        }
        None => MESSAGE_MODEL.to_owned(),
    }
}

/// Settings of the prompt path that are per model, not per request.
#[derive(Debug, Clone)]
pub struct PromptOptions {
    /// The level used when a request names none (Strata: `STRATA_INKLING_EFFORT`, default
    /// `low`).
    pub default_effort: EffortWord,
    /// Texts that stay ordinary text when they appear inside a message or a tool definition:
    /// every special token of the tokenizer ([`crate::InklingTokenizer::special_texts`]).
    /// The default is the known Inkling special tokens ([`crate::special::KNOWN`]).
    pub literal_tags: Vec<String>,
    /// Keep completed empty assistant turns (Strata: `STRATA_KEEP_EMPTY_TURNS=1`); by default an
    /// assistant message that is not the last and has no text, image or tool call is dropped.
    pub keep_empty_turns: bool,
}

impl Default for PromptOptions {
    fn default() -> Self {
        PromptOptions {
            default_effort: EffortWord::Low,
            literal_tags: KNOWN.iter().map(|(t, _)| (*t).to_owned()).collect(),
            keep_empty_turns: false,
        }
    }
}

/// One chat request's prompt inputs.
#[derive(Debug, Clone, Copy, Default)]
pub struct PromptRequest<'a> {
    /// OpenAI-style messages (`role`, `content`, `reasoning_content`, `tool_calls`, `name`,
    /// `tool_call_id`).
    pub messages: &'a [Json],
    /// Tool definitions (OpenAI `{"type": "function", "function": {...}}` or flat
    /// `{"name", "description", "parameters"}`); `None` or empty means no tools.
    pub tools: Option<&'a [Json]>,
    /// The client's `reasoning_effort` (string, number, bool or null).
    pub reasoning_effort: Option<&'a Json>,
    /// The client's `enable_thinking` (`false` forces level 0).
    pub enable_thinking: Option<bool>,
    /// Extra template variables (`chat_template_kwargs`); `reasoning_effort`,
    /// `enable_thinking` and `thinking_mode` in here are replaced by the resolved level.
    pub template_vars: &'a [(String, Json)],
}

/// A rendered, finished prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedPrompt {
    /// The prompt text.
    pub text: String,
    /// Byte ranges of `text` that came from messages or tools and spell a special token: they
    /// are encoded as ordinary text.
    pub literal_spans: Vec<Range<usize>>,
    /// The resolved thinking level.
    pub effort: Effort,
    /// Whether the request had tools.
    pub has_tools: bool,
}

impl RenderedPrompt {
    /// Whether the model is expected to think (level above 0): the reply opens its own thinking
    /// turn instead of starting as text.
    pub fn thinking(&self) -> bool {
        self.effort.thinking()
    }
}

/// Render and finish a request's prompt (Strata's `Service.render_prompt` for Inkling, with the
/// literal marking of `Service.encode_prompt`). The opt-in `effort_position: "end"` mode
/// (#7241) is not implemented.
pub fn render_prompt(
    template: &ChatTemplate,
    req: &PromptRequest<'_>,
    opts: &PromptOptions,
) -> Result<RenderedPrompt> {
    let effort = effort_of(
        req.reasoning_effort,
        req.enable_thinking,
        opts.default_effort,
    )?;
    let thinking = effort.thinking();
    let has_tools = req.tools.is_some_and(|t| !t.is_empty());

    let marks = Marks::new(&opts.literal_tags);
    let (messages, tools) = marks.mark(req.messages, req.tools);

    let prepared = prepare_messages(&messages, has_tools, thinking);
    // `ChatTemplate.render`: completed empty assistant turns are not examples for the reply.
    let last = prepared.len().saturating_sub(1);
    let kept: Vec<Json> = prepared
        .into_iter()
        .enumerate()
        .filter(|(i, m)| opts.keep_empty_turns || *i == last || !is_empty_assistant_turn(m))
        .map(|(_, m)| m)
        .collect();
    let kept = prepare_messages(&kept, false, thinking);

    let mut vars: Vec<(String, Json)> = req
        .template_vars
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "thinking_mode" | "reasoning_effort" | "enable_thinking"
            )
        })
        .cloned()
        .collect();
    vars.push(("reasoning_effort".into(), effort.to_json()));
    vars.push(("enable_thinking".into(), Json::Bool(thinking)));

    let rendered = template.render(&kept, tools.as_deref(), &vars)?;
    let finished = finish_prompt(&rendered, has_tools, false, thinking);
    let (text, literal_spans) = marks.unmark(&finished);
    Ok(RenderedPrompt {
        text,
        literal_spans,
        effort,
        has_tools,
    })
}

/// An assistant message with no text, no image and no tool call.
fn is_empty_assistant_turn(m: &Json) -> bool {
    if m.get("role").and_then(Json::as_str) != Some("assistant") {
        return false;
    }
    let content = m.get("content");
    let text = match content {
        Some(Json::String(s)) => s.clone(),
        Some(Json::Array(parts)) => parts
            .iter()
            .filter(|p| {
                matches!(p.get("type"), None | Some(Json::Null))
                    || matches!(
                        p.get("type").and_then(Json::as_str),
                        Some("text" | "input_text")
                    )
            })
            .filter_map(|p| p.get("text").and_then(Json::as_str))
            .collect(),
        _ => String::new(),
    };
    let has_image = matches!(content, Some(Json::Array(parts)) if parts.iter().any(|p| {
        matches!(p.get("type").and_then(Json::as_str), Some("image_url" | "input_image" | "image"))
    }));
    text.trim().is_empty() && !has_image && !m.get("tool_calls").is_some_and(Json::is_truthy)
}

/// First private-use code point of the literal marks (clear of Strata's own think marks).
const MARK0: u32 = 0xF0E10;

/// Literal marking: each special token text inside a message or tool definition is swapped for
/// a private-use character before rendering and swapped back after, so the encoder can tell the
/// template's special tokens from the same text written by a client.
struct Marks {
    /// `(tag, mark)`, longest tag first.
    tags: Vec<(String, char)>,
}

impl Marks {
    fn new(literals: &[String]) -> Self {
        let mut sorted: Vec<&String> = literals.iter().filter(|t| !t.is_empty()).collect();
        sorted.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        sorted.dedup();
        let tags = sorted
            .into_iter()
            .enumerate()
            .filter_map(|(k, t)| {
                let code = MARK0.checked_add(u32::try_from(k).ok()?)?;
                (code < 0x10_FFFE)
                    .then(|| char::from_u32(code))
                    .flatten()
                    .map(|c| (t.clone(), c))
            })
            .collect();
        Marks { tags }
    }

    fn has_tag(&self, v: &Json) -> bool {
        self.tags.iter().any(|(t, _)| v.contains_text_in_values(t))
    }

    fn mark_str(&self, s: &str) -> String {
        let mut out = s.to_owned();
        for (tag, mark) in &self.tags {
            if out.contains(tag.as_str()) {
                out = out.replace(tag.as_str(), &mark.to_string());
            }
        }
        out
    }

    /// Mark messages (every value but a message's `role`) and tools; unchanged copies when no
    /// literal occurs.
    fn mark(&self, messages: &[Json], tools: Option<&[Json]>) -> (Vec<Json>, Option<Vec<Json>>) {
        let any = messages.iter().any(|m| self.has_tag(m))
            || tools.is_some_and(|t| t.iter().any(|x| self.has_tag(x)));
        if !any {
            return (messages.to_vec(), tools.map(<[Json]>::to_vec));
        }
        let f = |s: &str| self.mark_str(s);
        let messages = messages
            .iter()
            .map(|m| match m {
                Json::Object(pairs) => Json::Object(
                    pairs
                        .iter()
                        .map(|(k, v)| {
                            if k == "role" {
                                (k.clone(), v.clone())
                            } else {
                                (k.clone(), v.map_strings(&f))
                            }
                        })
                        .collect(),
                ),
                other => other.clone(),
            })
            .collect();
        let tools = tools.map(|t| t.iter().map(|x| x.map_strings(&f)).collect());
        (messages, tools)
    }

    /// Swap marks back and record where they were.
    fn unmark(&self, text: &str) -> (String, Vec<Range<usize>>) {
        let mut out = String::with_capacity(text.len());
        let mut spans = Vec::new();
        for c in text.chars() {
            match self.tags.iter().find(|(_, m)| *m == c) {
                Some((tag, _)) => {
                    let start = out.len();
                    out.push_str(tag);
                    spans.push(start..out.len());
                }
                None => out.push(c),
            }
        }
        (out, spans)
    }
}

impl Json {
    /// Whether `needle` occurs in a string value (keys not searched).
    fn contains_text_in_values(&self, needle: &str) -> bool {
        match self {
            Json::String(s) => s.contains(needle),
            Json::Array(a) => a.iter().any(|v| v.contains_text_in_values(needle)),
            Json::Object(o) => o.iter().any(|(_, v)| v.contains_text_in_values(needle)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn effort_aliases_numbers_and_defaults() {
        let n = |v: Option<Json>| normalize_effort(v.as_ref(), EffortWord::Low).unwrap();
        for v in [
            "\"none\"",
            "\"off\"",
            "\"no_think\"",
            "\"disabled\"",
            "false",
            "0",
            "0.0",
            "\"0\"",
        ] {
            assert_eq!(n(Some(j(v))), Effort::Word(EffortWord::None), "{v}");
        }
        for (v, w) in [
            ("\"minimal\"", EffortWord::Minimal),
            ("\"low\"", EffortWord::Low),
            ("\"medium\"", EffortWord::Medium),
            ("\"med\"", EffortWord::Medium),
            ("\"high\"", EffortWord::High),
            ("\"xhigh\"", EffortWord::Xhigh),
            ("\"max\"", EffortWord::Max),
            ("\"MAX\"", EffortWord::Max),
            ("\"maximum\"", EffortWord::Max),
            ("5", EffortWord::Max),
        ] {
            assert_eq!(n(Some(j(v))), Effort::Word(w), "{v}");
        }
        assert_eq!(n(Some(j("0.5"))), Effort::Number(0.5));
        assert_eq!(n(Some(j("\"0.3\""))), Effort::Number(0.3));
        assert_eq!(n(None), Effort::Word(EffortWord::Low));
        assert_eq!(n(Some(j("\"\""))), Effort::Word(EffortWord::Low));
        assert_eq!(n(Some(j("true"))), Effort::Word(EffortWord::Low));
        assert!(matches!(
            normalize_effort(Some(&j("\"extreme\"")), EffortWord::Low),
            Err(FrontError::InvalidEffort(_))
        ));
        assert!(normalize_effort(Some(&j("\"nan\"")), EffortWord::Low).is_err());
        // enable_thinking false wins.
        assert_eq!(
            effort_of(Some(&j("\"high\"")), Some(false), EffortWord::Low).unwrap(),
            Effort::Word(EffortWord::None)
        );
        assert!(effort_of(None, None, EffortWord::Low).unwrap().thinking());
        assert!(
            !effort_of(Some(&j("\"none\"")), None, EffortWord::Low)
                .unwrap()
                .thinking()
        );
    }

    #[test]
    fn prepare_messages_parses_string_arguments_without_touching_the_input() {
        let msgs = vec![
            j(r#"{"role":"user","content":"check file"}"#),
            j(
                r#"{"role":"assistant","content":null,"reasoning_content":"plan","tool_calls":[
                {"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\": \"a.py\", \"b\": 1}"}},
                {"id":"call_2","type":"function","function":{"name":"x","arguments":"[1]"}},
                {"id":"call_3","type":"function","function":{"name":"x","arguments":"not json"}},
                {"id":"call_4","type":"function","function":{"name":"x","arguments":"  "}},
                {"id":"call_5","type":"function","function":{"name":"x"}}]}"#,
            ),
        ];
        let out = prepare_messages(&msgs, false, false);
        let args: Vec<String> = match out[1].get("tool_calls") {
            Some(Json::Array(calls)) => calls
                .iter()
                .map(|c| {
                    c.get("function")
                        .and_then(|f| f.get("arguments"))
                        .unwrap()
                        .to_string()
                })
                .collect(),
            _ => panic!(),
        };
        assert_eq!(
            args,
            [
                r#"{"path":"a.py","b":1}"#,
                r#"{"value":[1]}"#,
                r#"{"raw":"not json"}"#,
                "{}",
                "{}"
            ]
        );
        assert!(msgs[1].to_string().contains(r#""arguments":"{\"path\""#));
    }

    #[test]
    fn forced_thinking_marks_earlier_answers_only() {
        let conv = vec![
            j(r#"{"role":"user","content":"q"}"#),
            j(r#"{"role":"assistant","content":"a"}"#),
            j(r#"{"role":"assistant","name":"bot","content":"a"}"#),
            j(r#"{"role":"assistant","content":"","reasoning_content":"mine"}"#),
            j(r#"{"role":"assistant","content":""}"#),
            j(r#"{"role":"user","content":"r"}"#),
            j(r#"{"role":"assistant","content":"partial"}"#),
        ];
        let out = prepare_messages(&conv, true, false);
        let rc: Vec<Option<&str>> = out
            .iter()
            .map(|m| m.get("reasoning_content").and_then(Json::as_str))
            .collect();
        assert_eq!(
            rc,
            [
                None,
                Some(EMPTY_THINK_MARK),
                None,
                Some("mine"),
                None,
                None,
                None
            ]
        );
        // Thinking on or no tools: nothing marked.
        assert!(
            !prepare_messages(&conv, true, true)
                .iter()
                .any(|m| m.contains_text(EMPTY_THINK_MARK))
        );
        assert!(
            !prepare_messages(&conv, false, false)
                .iter()
                .any(|m| m.contains_text(EMPTY_THINK_MARK))
        );
        // A marker already present turns the replay off.
        let mut evil = conv.clone();
        evil[0] = j(&format!(
            r#"{{"role":"user","content":"x{EMPTY_THINK_MARK}y"}}"#
        ));
        let out = prepare_messages(&evil, true, false);
        assert!(
            !out.iter().any(
                |m| m.get("reasoning_content").and_then(Json::as_str) == Some(EMPTY_THINK_MARK)
            )
        );
    }

    #[test]
    fn finish_prompt_cases_from_strata() {
        let base = "<|message_system|><|content_text|>Thinking effort level: 0<|end_message|>\
                    <|message_user|><|content_text|>Say hello in five words.<|end_message|>";
        let plain = finish_prompt(base, false, false, false);
        assert!(plain.ends_with("<|message_model|><|content_text|>"));
        assert_eq!(finish_prompt(&plain, false, false, false), plain);
        let tools = finish_prompt(base, true, false, false);
        assert!(tools.ends_with(EMPTY_THINKING_TURN));
        assert_eq!(finish_prompt(&tools, true, false, false), tools);
        let open = format!("{base}<|message_model|>");
        assert_eq!(
            finish_prompt(&open, false, false, false),
            format!("{open}<|content_text|>")
        );
        assert_eq!(
            finish_prompt(&open, true, false, false),
            format!("{open}<|content_thinking|><|end_message|>")
        );
        assert_eq!(finish_prompt(base, true, true, false), base);
        assert_eq!(finish_prompt(base, false, false, true), base);
        assert_eq!(finish_prompt(base, true, false, true), base);
        assert_eq!(
            finish_prompt(&format!("a{EMPTY_THINK_MARK}b"), true, true, false),
            "ab"
        );
    }

    #[test]
    fn forced_opener() {
        assert_eq!(
            forced_call_opener(Some("read_file")),
            r#"<|message_model|>read_file<|content_invoke_tool_json|>{"name":"read_file","args":"#
        );
        assert_eq!(forced_call_opener(None), "<|message_model|>");
    }

    #[test]
    fn marks_round_trip_with_spans() {
        let marks = Marks::new(&["<|end_message|>".to_owned(), "<|a|>".to_owned()]);
        let (msgs, _) = marks.mark(
            &[j(
                r#"{"role":"user","content":"x <|end_message|> y <|a|>"}"#,
            )],
            None,
        );
        let marked = msgs[0]
            .get("content")
            .and_then(Json::as_str)
            .unwrap()
            .to_owned();
        assert!(!marked.contains("<|"));
        let (text, spans) = marks.unmark(&format!("<|a|>{marked}"));
        assert_eq!(text, "<|a|>x <|end_message|> y <|a|>");
        assert_eq!(
            spans.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["<|end_message|>", "<|a|>"]
        );
    }
}
