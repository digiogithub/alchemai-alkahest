//! The HTTP routes, shaped like llama-server's.
//!
//! What Alkahest calls on a llama-server upstream for chat, and therefore what is served here:
//!
//! - `GET /health`: the supervisor's readiness probe (2xx = ready; 503 while loading).
//! - `POST /v1/chat/completions`: the OpenAI proxy, the Anthropic translator (always streamed,
//!   with `timings_per_token`), the Responses translator and Ollama `/api/chat` and
//!   `/api/generate` (non-raw) all send chat requests here.
//! - `POST /apply-template` then `POST /tokenize`: Anthropic `count_tokens` (and the decision
//!   API, which this engine cannot serve: it needs log probabilities).
//! - `POST /detokenize` and `GET /props` (`default_generation_settings.n_ctx`): input fitting.
//! - `GET /v1/models`: model listing.
//!
//! Not served (the Strata adapter does not declare the capabilities that use them): `/completion`
//! and `/v1/completions` (raw prompts), `/infill`, embeddings, rerank, `/slots`, `/metrics`.

use std::sync::Arc;

use alkahest_strata_front::{ChatTemplate, InklingTokenizer, PromptOptions, render_prompt};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::engine::{EngineHost, EngineState, Job, JobMsg, run_job};
use crate::error::ApiError;
use crate::reply::{
    Delta, ReplyText, ResponseMeta, Timings, delta_json, finish_reason, usage_json,
};
use crate::request::{ChatRequest, PromptInputs, parse_object};

/// Largest request body. Agent conversations with tool results can be large; llama-server
/// itself has no limit.
const BODY_LIMIT: usize = 64 * 1024 * 1024;

/// Tokenizer, template and prompt settings: the CPU side of a request.
#[derive(Debug)]
pub struct Front {
    /// Inkling's tokenizer.
    pub tokenizer: Arc<InklingTokenizer>,
    /// The chat template.
    pub template: Arc<ChatTemplate>,
    /// Default effort and literal tags.
    pub prompt: PromptOptions,
}

impl Front {
    /// Renders and finishes a request's prompt.
    pub fn render(
        &self,
        inputs: &PromptInputs,
    ) -> Result<alkahest_strata_front::RenderedPrompt, ApiError> {
        render_prompt(&self.template, &inputs.as_prompt_request(), &self.prompt)
            .map_err(front_error)
    }

    /// Renders and encodes a request's prompt into engine ids.
    pub fn encode(&self, inputs: &PromptInputs) -> Result<Vec<i32>, ApiError> {
        let prompt = self.render(inputs)?;
        let ids = self.tokenizer.encode_prompt(&prompt).map_err(front_error)?;
        ids.into_iter()
            .map(|id| i32::try_from(id).map_err(|_| ApiError::internal("token id overflow")))
            .collect()
    }
}

/// Template rejections and bad efforts are the client's; the rest is ours.
fn front_error(e: alkahest_strata_front::FrontError) -> ApiError {
    use alkahest_strata_front::FrontError;
    match e {
        FrontError::TemplateRejected(_) | FrontError::InvalidEffort(_) => {
            ApiError::bad_request(e.to_string())
        }
        other => ApiError::internal(other.to_string()),
    }
}

/// Per-server settings the handlers read.
#[derive(Debug)]
pub struct Settings {
    /// Model name in responses and `/v1/models`.
    pub alias: String,
    /// `max_tokens` when a request names none, capped by the room left in the context.
    pub default_max_tokens: u32,
}

/// Shared handler state.
#[derive(Debug, Clone)]
pub struct AppState {
    /// The engine.
    pub host: Arc<EngineHost>,
    /// Tokenizer and template.
    pub front: Arc<Front>,
    /// Settings.
    pub settings: Arc<Settings>,
    /// Fires on shutdown: requests in flight are cancelled.
    pub shutdown: CancellationToken,
}

/// The bridge's routes.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/health", get(health))
        .route("/v1/models", get(models))
        .route("/models", get(models))
        .route("/props", get(props))
        .route("/v1/chat/completions", post(chat))
        .route("/chat/completions", post(chat))
        .route("/tokenize", post(tokenize))
        .route("/detokenize", post(detokenize))
        .route("/apply-template", post(apply_template))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(state)
}

/// `GET /health`: `{"status": "ok"}` once the engine printed READY; 503 before (loading) and
/// after it died.
async fn health(State(s): State<AppState>) -> Response {
    match s.host.state() {
        EngineState::Ready { .. } => Json(json!({"status": "ok"})).into_response(),
        EngineState::Loading => ApiError::unavailable("Loading model").into_response(),
        EngineState::Failed(why) => ApiError::unavailable(why).into_response(),
    }
}

/// `GET /v1/models`.
async fn models(State(s): State<AppState>) -> Response {
    let mut meta = json!({"n_vocab": s.front.tokenizer.vocab_size()});
    if let EngineState::Ready {
        max_ctx, engine, ..
    } = s.host.state()
    {
        meta["n_ctx"] = json!(max_ctx);
        meta["engine"] = json!(engine);
    }
    Json(json!({
        "object": "list",
        "data": [{
            "id": s.settings.alias,
            "object": "model",
            "created": 0,
            "owned_by": "strata",
            "meta": meta,
        }],
    }))
    .into_response()
}

/// `GET /props`: the parts of llama-server's answer Alkahest reads.
async fn props(State(s): State<AppState>) -> Response {
    let n_ctx = match s.host.state() {
        EngineState::Ready { max_ctx, .. } => json!(max_ctx),
        _ => Value::Null,
    };
    Json(json!({
        "default_generation_settings": {"n_ctx": n_ctx},
        "total_slots": 1,
        "model_alias": s.settings.alias,
        "chat_template": s.front.template.source(),
        "modalities": {"vision": false, "audio": false},
        "build_info": crate::FINGERPRINT,
    }))
    .into_response()
}

/// `POST /tokenize`: `{content, add_special, parse_special (default true), with_pieces}` to
/// `{"tokens": [...]}`. Inkling adds no BOS, so `add_special` changes nothing.
async fn tokenize(State(s): State<AppState>, body: Bytes) -> Result<Response, ApiError> {
    let body = parse_object(&body)?;
    let content = match body.get("content") {
        Some(alkahest_strata_front::Json::String(c)) => c.clone(),
        _ => return Err(ApiError::bad_request("content: must be a string")),
    };
    let parse_special = !matches!(
        body.get("parse_special"),
        Some(alkahest_strata_front::Json::Bool(false))
    );
    let with_pieces = matches!(
        body.get("with_pieces"),
        Some(alkahest_strata_front::Json::Bool(true))
    );
    let front = Arc::clone(&s.front);
    let doc = blocking(move || {
        let ids = front
            .tokenizer
            .encode(&content, parse_special)
            .map_err(front_error)?;
        if !with_pieces {
            return Ok(json!({"tokens": ids}));
        }
        let pieces: Vec<Value> = ids
            .iter()
            .map(|id| {
                let bytes = front.tokenizer.token_bytes(*id).map_err(front_error)?;
                Ok(json!({"id": id, "piece": String::from_utf8_lossy(&bytes)}))
            })
            .collect::<Result<_, ApiError>>()?;
        Ok(json!({"tokens": pieces}))
    })
    .await?;
    Ok(Json(doc).into_response())
}

/// `POST /detokenize`: `{"tokens": [...]}` to `{"content": "..."}`.
async fn detokenize(State(s): State<AppState>, body: Bytes) -> Result<Response, ApiError> {
    let body: Value = serde_json::from_slice(&body)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))?;
    let ids: Vec<u32> = body
        .get("tokens")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::bad_request("tokens: must be an array of token ids"))?
        .iter()
        .map(|v| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| ApiError::bad_request("tokens: must be an array of token ids"))
        })
        .collect::<Result<_, _>>()?;
    let content = s
        .front
        .tokenizer
        .decode(&ids)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(json!({"content": content})).into_response())
}

/// `POST /apply-template`: `{messages, tools, tool_choice, chat_template_kwargs,
/// reasoning_effort}` to `{"prompt": "..."}`, the finished prompt the engine would get.
async fn apply_template(State(s): State<AppState>, body: Bytes) -> Result<Response, ApiError> {
    let body = parse_object(&body)?;
    let inputs = PromptInputs::from_body(&body)?;
    let front = Arc::clone(&s.front);
    let prompt = blocking(move || front.render(&inputs)).await?;
    Ok(Json(json!({"prompt": prompt.text})).into_response())
}

/// Runs CPU-heavy front work (template rendering, BPE) off the async workers.
async fn blocking<T, F>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("front task failed: {e}")))?
}

/// `POST /v1/chat/completions`.
async fn chat(State(s): State<AppState>, body: Bytes) -> Result<Response, ApiError> {
    let req = ChatRequest::parse(&body)?;
    let max_ctx = s.host.ready_ctx()?;
    let front = Arc::clone(&s.front);
    let inputs = req.prompt.clone();
    let ids = blocking(move || front.encode(&inputs)).await?;
    if ids.is_empty() {
        return Err(ApiError::bad_request("the prompt is empty"));
    }
    // The engine accepts prompts of 1 ..= max_ctx - 1 tokens; the reply gets the rest.
    let ctx = max_ctx as usize;
    if ids.len() >= ctx {
        return Err(ApiError::bad_request(format!(
            "the prompt is {} tokens, the context holds {max_ctx}: it does not fit",
            ids.len()
        )));
    }
    let room = u32::try_from(ctx - ids.len()).unwrap_or(u32::MAX);
    let max_new = req
        .max_tokens
        .unwrap_or(s.settings.default_max_tokens)
        .min(room);
    let job = Job {
        ids,
        max_new,
        opts: req.sampling.clone(),
        timings_per_token: req.timings_per_token,
        stop: req.stop.clone(),
    };
    let prompt_len = job.ids.len();
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(run_job(
        Arc::clone(&s.host),
        Arc::clone(&s.front.tokenizer),
        job,
        tx,
        s.shutdown.clone(),
    ));
    // Wait for the engine to be ours, so queueing and a dead engine still get a real status.
    match rx.recv().await {
        Some(JobMsg::Started) => {}
        Some(JobMsg::Failed(e)) => return Err(e),
        _ => return Err(ApiError::internal("the request ended before it started")),
    }
    let meta = ResponseMeta::new(&s.settings.alias);
    if req.stream {
        Ok(stream_response(rx, meta, prompt_len, req.include_usage))
    } else {
        collect_response(rx, meta, prompt_len).await
    }
}

/// A non-streamed reply: every delta folded into one `chat.completion`.
async fn collect_response(
    mut rx: mpsc::UnboundedReceiver<JobMsg>,
    meta: ResponseMeta,
    prompt_len: usize,
) -> Result<Response, ApiError> {
    let mut reply = ReplyText::default();
    while let Some(msg) = rx.recv().await {
        match msg {
            JobMsg::Delta(d, _) => reply.push(d),
            JobMsg::Done {
                generation: g,
                stopped,
            } => {
                let t = Timings::from_done(&g.done, prompt_len);
                let finish = if stopped {
                    "stop"
                } else {
                    finish_reason(&g.done.reason, !reply.tool_calls.is_empty())
                };
                return Ok(Json(meta.completion(&reply, finish, &t)).into_response());
            }
            JobMsg::Failed(e) => return Err(e),
            JobMsg::Started => {}
        }
    }
    Err(ApiError::internal("the request ended without a result"))
}

/// A streamed reply: llama-server's chunk sequence. Dropping the body (client gone) drops the
/// receiver, which cancels the generation.
fn stream_response(
    mut rx: mpsc::UnboundedReceiver<JobMsg>,
    meta: ResponseMeta,
    prompt_len: usize,
    include_usage: bool,
) -> Response {
    let body = async_stream::stream! {
        let first = meta.chunk(json!({"role": "assistant", "content": null}), None);
        yield Ok::<_, std::convert::Infallible>(sse(&first));
        let mut tool_calls = false;
        while let Some(msg) = rx.recv().await {
            match msg {
                JobMsg::Delta(d, t) => {
                    tool_calls |= matches!(d, Delta::ToolCall(_));
                    let mut chunk = meta.chunk(delta_json(&d), None);
                    if let Some(t) = t {
                        chunk["timings"] = t.to_json();
                    }
                    yield Ok(sse(&chunk));
                }
                JobMsg::Done { generation: g, stopped } => {
                    let t = Timings::from_done(&g.done, prompt_len);
                    let finish = if stopped {
                        "stop"
                    } else {
                        finish_reason(&g.done.reason, tool_calls)
                    };
                    let mut last = meta.chunk(json!({}), Some(finish));
                    last["timings"] = t.to_json();
                    if include_usage {
                        yield Ok(sse(&last));
                        yield Ok(sse(&meta.usage_chunk(&t)));
                    } else {
                        last["usage"] = usage_json(&t);
                        yield Ok(sse(&last));
                    }
                    yield Ok("data: [DONE]\n\n".to_owned());
                    return;
                }
                JobMsg::Failed(e) => {
                    yield Ok(sse(&e.body()));
                    return;
                }
                JobMsg::Started => {}
            }
        }
        let e = ApiError::internal("the request ended without a result");
        yield Ok(sse(&e.body()));
    };
    let mut resp = Response::new(Body::from_stream(body));
    *resp.status_mut() = StatusCode::OK;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

/// One server-sent event.
fn sse(v: &Value) -> String {
    format!("data: {v}\n\n")
}
