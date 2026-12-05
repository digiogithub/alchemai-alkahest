//! OpenAI / llama-server request bodies to prompt inputs and engine options.
//!
//! Bodies are parsed straight into [`Json`], which keeps the client's key order: the Inkling
//! template writes tool definitions and tool-call arguments with `tojson`, and a different key
//! order would change the prompt tokens and defeat the engine's prefix cache.
//!
//! What the Strata engine cannot do is refused with a 400, as Strata's own front does
//! (`logprobs`, `top_logprobs`, `logit_bias`, `n_probs`, `n > 1`, structured output, images in
//! this phase). `stop` strings are matched by the bridge itself ([`crate::stop`]). Fields it does
//! not use (`cache_prompt`, `typical_p`, ...) are ignored, as llama-server ignores unknown fields.

use alkahest_strata::GenOpts;
use alkahest_strata_front::{Json, PromptRequest};

use crate::error::ApiError;

/// Sampling temperature when the request names none: Inkling's model card value, the one
/// Strata's front sends (`MODEL_CARD_SAMPLING`). The engine's own default would be greedy.
pub const DEFAULT_TEMPERATURE: f32 = 1.0;

/// The prompt part of a request: what the chat template renders.
#[derive(Debug, Clone, Default)]
pub struct PromptInputs {
    /// OpenAI-style messages.
    pub messages: Vec<Json>,
    /// Tool definitions; `None` when the request has none or `tool_choice` is `none`.
    pub tools: Option<Vec<Json>>,
    /// `reasoning_effort` (top level, else `chat_template_kwargs.reasoning_effort`).
    pub reasoning_effort: Option<Json>,
    /// `chat_template_kwargs.enable_thinking` (or a top-level `enable_thinking`).
    pub enable_thinking: Option<bool>,
    /// The other `chat_template_kwargs`, passed to the template as variables.
    pub template_vars: Vec<(String, Json)>,
}

impl PromptInputs {
    /// Reads the prompt fields of a request object. `messages` must be a non-empty array.
    pub fn from_body(body: &Json) -> Result<Self, ApiError> {
        let messages = match body.get("messages") {
            Some(Json::Array(m)) if !m.is_empty() => m.clone(),
            _ => return Err(ApiError::bad_request("messages: must be a non-empty array")),
        };
        for m in &messages {
            if !m.is_object() {
                return Err(ApiError::bad_request(
                    "messages: every message must be an object",
                ));
            }
            if has_image_part(m) {
                return Err(ApiError::bad_request(
                    "images are not supported by the Strata bridge yet",
                ));
            }
        }
        let tools = select_tools(body)?;
        let kwargs = match body.get("chat_template_kwargs") {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Object(pairs)) => pairs.clone(),
            Some(_) => {
                return Err(ApiError::bad_request(
                    "chat_template_kwargs: must be an object",
                ));
            }
        };
        let kwarg = |name: &str| kwargs.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let reasoning_effort = body
            .get("reasoning_effort")
            .filter(|v| !matches!(v, Json::Null))
            .or_else(|| kwarg("reasoning_effort"))
            .cloned();
        let enable_thinking = match kwarg("enable_thinking").or_else(|| body.get("enable_thinking"))
        {
            None | Some(Json::Null) => None,
            Some(Json::Bool(b)) => Some(*b),
            Some(_) => return Err(ApiError::bad_request("enable_thinking: must be a boolean")),
        };
        let template_vars = kwargs
            .iter()
            .filter(|(k, _)| k != "reasoning_effort" && k != "enable_thinking")
            .cloned()
            .collect();
        Ok(Self {
            messages,
            tools,
            reasoning_effort,
            enable_thinking,
            template_vars,
        })
    }

    /// The borrowed form [`alkahest_strata_front::render_prompt`] takes.
    pub fn as_prompt_request(&self) -> PromptRequest<'_> {
        PromptRequest {
            messages: &self.messages,
            tools: self.tools.as_deref(),
            reasoning_effort: self.reasoning_effort.as_ref(),
            enable_thinking: self.enable_thinking,
            template_vars: &self.template_vars,
        }
    }
}

/// A `/v1/chat/completions` request.
#[derive(Debug, Clone)]
pub struct ChatRequest {
    /// What the template renders.
    pub prompt: PromptInputs,
    /// `max_completion_tokens`, `max_tokens` or `n_predict`; `None` when absent or negative
    /// (llama-server's "until the context is full").
    pub max_tokens: Option<u32>,
    /// Sampling options for the engine.
    pub sampling: GenOpts,
    /// `stream`.
    pub stream: bool,
    /// `stream_options.include_usage`: a last chunk with `usage` and no choices.
    pub include_usage: bool,
    /// `timings_per_token`: every chunk carries `timings` (Alkahest's Anthropic translator
    /// asks for it to learn the prompt size early).
    pub timings_per_token: bool,
    /// `stop`: strings that end the answer text (a string or an array of strings; empty
    /// strings are dropped).
    pub stop: Vec<String>,
}

impl ChatRequest {
    /// Parses and validates a request body.
    pub fn parse(body: &[u8]) -> Result<Self, ApiError> {
        let body = parse_object(body)?;
        refuse_unsupported(&body)?;
        let prompt = PromptInputs::from_body(&body)?;
        let max_tokens = ["max_completion_tokens", "max_tokens", "n_predict"]
            .iter()
            .find_map(|k| {
                body.get(k)
                    .filter(|v| !matches!(v, Json::Null))
                    .map(|v| (k, v))
            })
            .map(|(k, v)| match int(v) {
                Some(n) if n < 0 => Ok(None),
                Some(n) => Ok(Some(u32::try_from(n).unwrap_or(u32::MAX))),
                None => Err(ApiError::bad_request(format!("{k}: must be an integer"))),
            })
            .transpose()?
            .flatten();
        let stream = flag(&body, "stream")?.unwrap_or(false);
        let include_usage = match body.get("stream_options") {
            Some(o @ Json::Object(_)) => flag(o, "include_usage")?.unwrap_or(false),
            _ => false,
        };
        let timings_per_token = flag(&body, "timings_per_token")?.unwrap_or(false);
        Ok(Self {
            prompt,
            max_tokens,
            sampling: sampling(&body)?,
            stream,
            include_usage,
            timings_per_token,
            stop: stop_strings(&body)?,
        })
    }
}

/// `stop` as OpenAI and llama-server accept it: absent or `null`, one string, or an array of
/// strings. Empty strings match nothing and are dropped.
fn stop_strings(body: &Json) -> Result<Vec<String>, ApiError> {
    let bad = || ApiError::bad_request("stop: must be a string or an array of strings");
    let all = match body.get("stop") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::String(s)) => vec![s.clone()],
        Some(Json::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(bad))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(bad()),
    };
    Ok(all.into_iter().filter(|s| !s.is_empty()).collect())
}

/// Parses a JSON object body.
pub fn parse_object(body: &[u8]) -> Result<Json, ApiError> {
    let text = std::str::from_utf8(body)
        .map_err(|_| ApiError::bad_request("the request body is not UTF-8"))?;
    match Json::parse(text) {
        Ok(v @ Json::Object(_)) => Ok(v),
        Ok(_) => Err(ApiError::bad_request(
            "the request body must be a JSON object",
        )),
        Err(e) => Err(ApiError::bad_request(format!("invalid JSON: {e}"))),
    }
}

/// 400 for what the engine cannot do. `false` / `null` / empty values are accepted, so a
/// client that spells out the defaults still works.
fn refuse_unsupported(body: &Json) -> Result<(), ApiError> {
    if flag(body, "logprobs")? == Some(true) {
        return Err(ApiError::bad_request(
            "logprobs is not supported by the Strata engine",
        ));
    }
    for key in ["top_logprobs", "n_probs"] {
        if body.get(key).and_then(int).is_some_and(|n| n > 0) {
            return Err(ApiError::bad_request(format!(
                "{key} is not supported by the Strata engine"
            )));
        }
    }
    match body.get("logit_bias") {
        None | Some(Json::Null) => {}
        Some(Json::Object(p)) if p.is_empty() => {}
        Some(Json::Array(a)) if a.is_empty() => {}
        Some(_) => {
            return Err(ApiError::bad_request(
                "logit_bias is not supported by the Strata engine",
            ));
        }
    }
    if let Some(n) = body.get("n").filter(|v| !matches!(v, Json::Null))
        && int(n) != Some(1)
    {
        return Err(ApiError::bad_request("only n = 1 is supported"));
    }
    if let Some(rf) = body
        .get("response_format")
        .filter(|v| !matches!(v, Json::Null))
    {
        let kind = rf.get("type").and_then(Json::as_str).unwrap_or("text");
        if kind != "text" {
            return Err(ApiError::bad_request(format!(
                "response_format {kind} is not supported by the Strata engine (no grammar sampling)"
            )));
        }
    }
    for key in ["grammar", "json_schema"] {
        if body
            .get(key)
            .is_some_and(|v| !matches!(v, Json::Null) && v.is_truthy())
        {
            return Err(ApiError::bad_request(format!(
                "{key} is not supported by the Strata engine (no grammar sampling)"
            )));
        }
    }
    Ok(())
}

/// The tools the prompt declares. `tool_choice: "none"` declares none. A named choice keeps
/// only that tool; forcing the call itself (Strata's forced opener) is phase P4, so `required`
/// and named choices otherwise behave like `auto`.
fn select_tools(body: &Json) -> Result<Option<Vec<Json>>, ApiError> {
    let tools = match body.get("tools") {
        None | Some(Json::Null) => return Ok(None),
        Some(Json::Array(t)) if t.is_empty() => return Ok(None),
        Some(Json::Array(t)) => t.clone(),
        Some(_) => return Err(ApiError::bad_request("tools: must be an array")),
    };
    match body.get("tool_choice") {
        Some(Json::String(s)) if s == "none" => Ok(None),
        Some(choice @ Json::Object(_)) => {
            let Some(name) = choice
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Json::as_str)
            else {
                return Ok(Some(tools));
            };
            let kept: Vec<Json> = tools
                .into_iter()
                .filter(|t| tool_name(t) == Some(name))
                .collect();
            if kept.is_empty() {
                return Err(ApiError::bad_request(format!(
                    "tool_choice names {name}, which is not in tools"
                )));
            }
            Ok(Some(kept))
        }
        _ => Ok(Some(tools)),
    }
}

/// The name of an OpenAI (`{"function": {"name"}}`) or flat (`{"name"}`) tool definition.
fn tool_name(tool: &Json) -> Option<&str> {
    tool.get("function")
        .and_then(|f| f.get("name"))
        .or_else(|| tool.get("name"))
        .and_then(Json::as_str)
}

/// Whether a message carries an image content part.
fn has_image_part(message: &Json) -> bool {
    let Some(Json::Array(parts)) = message.get("content") else {
        return false;
    };
    parts.iter().any(|p| {
        matches!(
            p.get("type").and_then(Json::as_str),
            Some("image_url" | "image" | "input_image")
        )
    })
}

/// Sampling fields to engine options: OpenAI names and llama-server's (`repeat_penalty`,
/// `repeat_last_n`). A missing or negative seed gets a random one, so a temperature above 0
/// does not repeat the engine's fixed default seed on every request.
fn sampling(body: &Json) -> Result<GenOpts, ApiError> {
    let mut o = GenOpts {
        temperature: Some(float(body, "temperature")?.unwrap_or(DEFAULT_TEMPERATURE)),
        top_p: float(body, "top_p")?,
        min_p: float(body, "min_p")?,
        penalty_freq: float(body, "frequency_penalty")?,
        penalty_present: float(body, "presence_penalty")?,
        penalty_repeat: float(body, "repeat_penalty")?,
        ..GenOpts::default()
    };
    // llama-server: top_k <= 0 disables it; the engine clamps to 1..128, so leave its default.
    o.top_k = integer(body, "top_k")?
        .filter(|k| *k > 0)
        .map(|k| u32::try_from(k).unwrap_or(u32::MAX));
    o.penalty_last_n = integer(body, "repeat_last_n")?
        .filter(|n| *n > 0)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX));
    o.seed = Some(
        integer(body, "seed")?
            .filter(|s| *s >= 0)
            .map_or_else(|| u64::from(rand::random::<u32>()), |s| s.unsigned_abs()),
    );
    Ok(o)
}

/// An optional finite number field.
fn float(body: &Json, key: &str) -> Result<Option<f32>, ApiError> {
    match body.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Number(n)) => match n.as_f64() {
            Some(v) if v.is_finite() => Ok(Some(v as f32)),
            _ => Err(ApiError::bad_request(format!(
                "{key}: must be a finite number"
            ))),
        },
        Some(_) => Err(ApiError::bad_request(format!("{key}: must be a number"))),
    }
}

/// An optional integer field (an integral float such as `40.0` is accepted).
fn integer(body: &Json, key: &str) -> Result<Option<i64>, ApiError> {
    match body.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(v) => int(v)
            .map(Some)
            .ok_or_else(|| ApiError::bad_request(format!("{key}: must be an integer"))),
    }
}

/// An optional boolean field.
fn flag(body: &Json, key: &str) -> Result<Option<bool>, ApiError> {
    match body.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ApiError::bad_request(format!("{key}: must be a boolean"))),
    }
}

/// A JSON number as an integer, when it is one.
fn int(v: &Json) -> Option<i64> {
    let Json::Number(n) = v else { return None };
    n.as_i64().or_else(|| {
        n.as_f64()
            .filter(|f| f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15)
            .map(|f| f as i64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ChatRequest, ApiError> {
        ChatRequest::parse(text.as_bytes())
    }

    #[test]
    fn maps_sampling_and_limits() {
        let r = parse(
            r#"{"messages":[{"role":"user","content":"hi"}],"max_tokens":7,"temperature":0.5,
                "top_k":40,"top_p":0.9,"min_p":0.05,"repeat_penalty":1.1,"repeat_last_n":32,
                "frequency_penalty":0.2,"presence_penalty":0.3,"seed":11,"stream":true,
                "stream_options":{"include_usage":true},"timings_per_token":true}"#,
        )
        .unwrap();
        assert_eq!(r.max_tokens, Some(7));
        assert_eq!(r.sampling.temperature, Some(0.5));
        assert_eq!(r.sampling.top_k, Some(40));
        assert_eq!(r.sampling.top_p, Some(0.9));
        assert_eq!(r.sampling.min_p, Some(0.05));
        assert_eq!(r.sampling.penalty_repeat, Some(1.1));
        assert_eq!(r.sampling.penalty_last_n, Some(32));
        assert_eq!(r.sampling.penalty_freq, Some(0.2));
        assert_eq!(r.sampling.penalty_present, Some(0.3));
        assert_eq!(r.sampling.seed, Some(11));
        assert!(r.stream && r.include_usage && r.timings_per_token);
    }

    #[test]
    fn defaults_temperature_and_random_seed() {
        let r = parse(r#"{"messages":[{"role":"user","content":"hi"}],"n_predict":-1}"#).unwrap();
        assert_eq!(r.max_tokens, None);
        assert_eq!(r.sampling.temperature, Some(DEFAULT_TEMPERATURE));
        assert!(r.sampling.seed.is_some());
        assert_eq!(r.sampling.top_k, None);
        assert!(!r.stream);
    }

    #[test]
    fn completion_limit_wins() {
        let r = parse(
            r#"{"messages":[{"role":"user","content":"hi"}],"max_tokens":9,"max_completion_tokens":3}"#,
        )
        .unwrap();
        assert_eq!(r.max_tokens, Some(3));
    }

    #[test]
    fn refuses_what_strata_cannot_do() {
        for body in [
            r#"{"messages":[{"role":"user","content":"hi"}],"logprobs":true}"#,
            r#"{"messages":[{"role":"user","content":"hi"}],"top_logprobs":2}"#,
            r#"{"messages":[{"role":"user","content":"hi"}],"logit_bias":{"1":5}}"#,
            r#"{"messages":[{"role":"user","content":"hi"}],"n":2}"#,
            r#"{"messages":[{"role":"user","content":"hi"}],"response_format":{"type":"json_object"}}"#,
            r#"{"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:,"}}]}]}"#,
            r#"{"messages":[]}"#,
            r#"[1]"#,
        ] {
            let e = parse(body).unwrap_err();
            assert_eq!(e.status, axum::http::StatusCode::BAD_REQUEST, "{body}");
        }
        // Spelled-out defaults are fine.
        parse(r#"{"messages":[{"role":"user","content":"hi"}],"logprobs":false,"logit_bias":{},"n":1,"response_format":{"type":"text"}}"#).unwrap();
    }

    #[test]
    fn stop_strings_parse() {
        let r = parse(r#"{"messages":[{"role":"user","content":"hi"}],"stop":"END"}"#).unwrap();
        assert_eq!(r.stop, ["END"]);
        let r =
            parse(r#"{"messages":[{"role":"user","content":"hi"}],"stop":["a","","b"]}"#).unwrap();
        assert_eq!(r.stop, ["a", "b"]);
        let r = parse(r#"{"messages":[{"role":"user","content":"hi"}],"stop":null}"#).unwrap();
        assert!(r.stop.is_empty());
        for bad in [r#""stop":3"#, r#""stop":["a",1]"#] {
            let e = parse(&format!(
                r#"{{"messages":[{{"role":"user","content":"hi"}}],{bad}}}"#
            ))
            .unwrap_err();
            assert_eq!(e.status, axum::http::StatusCode::BAD_REQUEST, "{bad}");
        }
    }

    #[test]
    fn effort_and_kwargs() {
        let r = parse(
            r#"{"messages":[{"role":"user","content":"hi"}],
                "chat_template_kwargs":{"enable_thinking":false,"reasoning_effort":"high","x":1}}"#,
        )
        .unwrap();
        assert_eq!(r.prompt.enable_thinking, Some(false));
        assert_eq!(r.prompt.reasoning_effort, Some(Json::from("high")));
        assert_eq!(r.prompt.template_vars.len(), 1);
        let r = parse(
            r#"{"messages":[{"role":"user","content":"hi"}],"reasoning_effort":"medium",
                "chat_template_kwargs":{"reasoning_effort":"high"}}"#,
        )
        .unwrap();
        assert_eq!(r.prompt.reasoning_effort, Some(Json::from("medium")));
    }

    #[test]
    fn tool_choice_selects_tools() {
        let tools = r#"[{"type":"function","function":{"name":"a","parameters":{}}},
                        {"type":"function","function":{"name":"b","parameters":{}}}]"#;
        let r = parse(&format!(
            r#"{{"messages":[{{"role":"user","content":"hi"}}],"tools":{tools},"tool_choice":"none"}}"#
        ))
        .unwrap();
        assert!(r.prompt.tools.is_none());
        let r = parse(&format!(
            r#"{{"messages":[{{"role":"user","content":"hi"}}],"tools":{tools},
                "tool_choice":{{"type":"function","function":{{"name":"b"}}}}}}"#
        ))
        .unwrap();
        assert_eq!(r.prompt.tools.as_ref().map(Vec::len), Some(1));
        let e = parse(&format!(
            r#"{{"messages":[{{"role":"user","content":"hi"}}],"tools":{tools},
                "tool_choice":{{"type":"function","function":{{"name":"zz"}}}}}}"#
        ))
        .unwrap_err();
        assert_eq!(e.status, axum::http::StatusCode::BAD_REQUEST);
        let r = parse(&format!(
            r#"{{"messages":[{{"role":"user","content":"hi"}}],"tools":{tools},"tool_choice":"auto"}}"#
        ))
        .unwrap();
        assert_eq!(r.prompt.tools.as_ref().map(Vec::len), Some(2));
    }
}
