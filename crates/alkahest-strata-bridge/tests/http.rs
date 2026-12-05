//! The bridge over HTTP against the mock engine, with the synthetic tokenizer.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use alkahest_strata_bridge::ServeOutcome;
use common::{
    Bridge, END, EOS, MM, TEXT, TOOL_JSON, bytes, chat_body, script, synthetic_tokenizer,
    think_then_text,
};
use futures::StreamExt;
use serde_json::{Value, json};

#[tokio::test]
async fn health_is_503_until_ready() {
    let b = Bridge::start_with(&["--ready-delay-ms", "1500"], synthetic_tokenizer(), |_| {}).await;
    let (status, body) = b.get("/health").await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["error"]["message"], json!("Loading model"));
    let (status, _) = b.post("/v1/chat/completions", &chat_body("hi")).await;
    assert_eq!(status, 503);
    b.wait_ready().await;
    let (status, body) = b.get("/health").await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"status": "ok"}));
    let (outcome, _) = b.stop().await;
    assert_eq!(outcome, ServeOutcome::Shutdown);
}

#[tokio::test]
async fn non_stream_chat_has_reasoning_text_usage_and_timings() {
    let ids = think_then_text("hmm", "Hello");
    let b = Bridge::start(&["--script", &script(&ids)]).await;
    let (status, doc) = b.post("/v1/chat/completions", &chat_body("hi")).await;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["object"], json!("chat.completion"));
    assert_eq!(doc["model"], json!("test-model"));
    assert!(doc["id"].as_str().unwrap().starts_with("chatcmpl-"));
    let choice = &doc["choices"][0];
    assert_eq!(choice["finish_reason"], json!("stop"));
    assert_eq!(choice["message"]["role"], json!("assistant"));
    assert_eq!(choice["message"]["content"], json!("Hello"));
    assert_eq!(choice["message"]["reasoning_content"], json!("hmm"));
    let usage = &doc["usage"];
    let prompt = usage["prompt_tokens"].as_u64().unwrap();
    assert!(prompt > 0);
    assert_eq!(usage["completion_tokens"], json!(ids.len()));
    assert_eq!(usage["total_tokens"], json!(prompt + ids.len() as u64));
    let t = &doc["timings"];
    for key in [
        "cache_n",
        "prompt_n",
        "prompt_ms",
        "prompt_per_token_ms",
        "prompt_per_second",
        "predicted_n",
        "predicted_ms",
        "predicted_per_token_ms",
        "predicted_per_second",
    ] {
        assert!(
            t.get(key).is_some_and(Value::is_number),
            "timings.{key}: {t}"
        );
    }
    assert_eq!(t["predicted_n"], json!(ids.len()));
    assert_eq!(
        t["prompt_n"].as_u64().unwrap() + t["cache_n"].as_u64().unwrap(),
        prompt
    );
    // The sampling keys reach the engine; the default temperature is the model card's.
    let log = b.engine_log();
    assert!(log.contains("< GEN "), "{log}");
    assert!(log.contains("temperature=1"), "{log}");
    assert!(log.contains("seed="), "{log}");
}

#[tokio::test]
async fn stream_chat_sends_reasoning_then_text_then_finish_and_usage() {
    let ids = think_then_text("let me think", "Hi there");
    let b = Bridge::start(&["--script", &script(&ids)]).await;
    let mut body = chat_body("hi");
    body["stream"] = json!(true);
    body["stream_options"] = json!({"include_usage": true});
    body["timings_per_token"] = json!(true);
    let (status, events) = b.stream(&body).await;
    assert_eq!(status, 200);
    assert_eq!(events.last(), Some(&json!("[DONE]")));
    assert_eq!(events[0]["choices"][0]["delta"]["role"], json!("assistant"));
    assert_eq!(events[0]["object"], json!("chat.completion.chunk"));

    let mut reasoning = String::new();
    let mut content = String::new();
    let mut content_started_before_reasoning_ended = false;
    let mut finish = None;
    let mut usage = None;
    for ev in &events[..events.len() - 1] {
        let choices = ev["choices"].as_array().unwrap();
        if choices.is_empty() {
            usage = Some(ev["usage"].clone());
            assert!(ev["timings"]["predicted_n"].is_number());
            continue;
        }
        let delta = &choices[0]["delta"];
        if let Some(r) = delta["reasoning_content"].as_str() {
            if !content.is_empty() {
                content_started_before_reasoning_ended = true;
            }
            reasoning.push_str(r);
            assert!(ev["timings"]["predicted_n"].is_number(), "{ev}");
        }
        if let Some(c) = delta["content"].as_str() {
            content.push_str(c);
            assert!(ev["timings"]["prompt_n"].is_number(), "{ev}");
        }
        if let Some(f) = choices[0]["finish_reason"].as_str() {
            finish = Some(f.to_owned());
            assert_eq!(ev["timings"]["predicted_n"], json!(ids.len()));
        }
    }
    assert_eq!(reasoning, "let me think");
    assert_eq!(content, "Hi there");
    assert!(!content_started_before_reasoning_ended);
    assert_eq!(finish.as_deref(), Some("stop"));
    let usage = usage.expect("usage chunk");
    assert_eq!(usage["completion_tokens"], json!(ids.len()));
}

#[tokio::test]
async fn max_tokens_gives_finish_reason_length() {
    let ids = think_then_text("a long thought", "answer");
    let b = Bridge::start(&["--script", &script(&ids)]).await;
    let mut body = chat_body("hi");
    body["max_tokens"] = json!(4);
    let (status, doc) = b.post("/v1/chat/completions", &body).await;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["choices"][0]["finish_reason"], json!("length"));
    assert_eq!(doc["usage"]["completion_tokens"], json!(4));
    assert_eq!(
        doc["choices"][0]["message"]["reasoning_content"],
        json!("a ")
    );
    assert!(b.engine_log().contains("< GEN 4 "));
    // Streamed too.
    body["stream"] = json!(true);
    let (_, events) = b.stream(&body).await;
    let finish: Vec<&str> = events
        .iter()
        .filter_map(|e| e["choices"][0]["finish_reason"].as_str())
        .collect();
    assert_eq!(finish, ["length"]);
}

#[tokio::test]
async fn max_tokens_is_clamped_to_the_room_left() {
    let b = Bridge::start(&["--max-context", "4096", "--script", "72,105"]).await;
    let mut body = chat_body("hi");
    body["max_tokens"] = json!(1_000_000);
    let (status, _) = b.post("/v1/chat/completions", &body).await;
    assert_eq!(status, 200);
    let log = b.engine_log();
    let max_new: u32 = log
        .lines()
        .find_map(|l| l.strip_prefix("< GEN "))
        .and_then(|l| l.split(' ').next())
        .unwrap()
        .parse()
        .unwrap();
    assert!(max_new < 4096 && max_new > 3000, "{log}");
}

#[tokio::test]
async fn tool_calls_map_to_openai_tool_calls() {
    let mut ids = vec![MM];
    ids.extend(bytes("get_time"));
    ids.push(TOOL_JSON);
    ids.extend(bytes(
        r#"{"name": "get_time", "args": {"tz": "UTC", "fmt": 24}}"#,
    ));
    ids.extend([END, EOS]);
    let b = Bridge::start(&["--script", &script(&ids)]).await;
    let mut body = chat_body("what time is it?");
    body["tools"] = json!([{"type": "function", "function": {
        "name": "get_time", "parameters": {"type": "object", "properties": {"tz": {"type": "string"}}}}}]);
    let (status, doc) = b.post("/v1/chat/completions", &body).await;
    assert_eq!(status, 200, "{doc}");
    let choice = &doc["choices"][0];
    assert_eq!(choice["finish_reason"], json!("tool_calls"));
    let call = &choice["message"]["tool_calls"][0];
    assert_eq!(call["type"], json!("function"));
    assert!(call["id"].as_str().unwrap().starts_with("call_"));
    assert_eq!(call["function"]["name"], json!("get_time"));
    // Arguments are a JSON string with the model's key order.
    assert_eq!(
        call["function"]["arguments"],
        json!(r#"{"tz":"UTC","fmt":24}"#)
    );
    assert_eq!(choice["message"]["content"], Value::Null);

    body["stream"] = json!(true);
    let (_, events) = b.stream(&body).await;
    let calls: Vec<&Value> = events
        .iter()
        .filter_map(|e| e["choices"][0]["delta"].get("tool_calls"))
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][0]["index"], json!(0));
    assert_eq!(calls[0][0]["function"]["name"], json!("get_time"));
    let finish: Vec<&str> = events
        .iter()
        .filter_map(|e| e["choices"][0]["finish_reason"].as_str())
        .collect();
    assert_eq!(finish, ["tool_calls"]);
}

#[tokio::test]
async fn a_prompt_that_does_not_fit_is_400_and_never_sent() {
    let b = Bridge::start(&["--max-context", "16"]).await;
    let (status, doc) = b
        .post(
            "/v1/chat/completions",
            &chat_body("this prompt is far too long"),
        )
        .await;
    assert_eq!(status, 400, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("does not fit")
    );
    assert_eq!(doc["error"]["type"], json!("invalid_request_error"));
    assert!(!b.engine_log().contains("< GEN"));
}

#[tokio::test]
async fn logprobs_and_logit_bias_are_400() {
    let b = Bridge::start(&[]).await;
    for (k, v) in [
        ("logprobs", json!(true)),
        ("logit_bias", json!({"42": 3})),
        ("response_format", json!({"type": "json_object"})),
    ] {
        let mut body = chat_body("hi");
        body[k] = v;
        let (status, doc) = b.post("/v1/chat/completions", &body).await;
        assert_eq!(status, 400, "{k}: {doc}");
        assert!(doc["error"]["message"].is_string());
    }
    assert!(!b.engine_log().contains("< GEN"));
}

#[tokio::test]
async fn client_disconnect_sends_stop_and_frees_the_engine() {
    let mut ids = vec![MM, TEXT];
    ids.extend(std::iter::repeat_n(97, 4000));
    let b = Bridge::start(&["--script", &script(&ids), "--token-delay-ms", "5"]).await;
    let mut body = chat_body("hi");
    body["stream"] = json!(true);
    let resp = reqwest::Client::new()
        .post(b.url("/v1/chat/completions"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut chunks = resp.bytes_stream();
    let mut seen = String::new();
    while !seen.contains("\"content\":\"a") {
        seen.push_str(&String::from_utf8_lossy(
            &chunks.next().await.unwrap().unwrap(),
        ));
    }
    drop(chunks);
    assert!(b.wait_log("< STOP").await, "{}", b.engine_log());
    // The cancelled request drained to its DONE: the next one runs at once.
    let started = Instant::now();
    let mut next = chat_body("again");
    next["max_tokens"] = json!(3);
    let (status, doc) = b.post("/v1/chat/completions", &next).await;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["choices"][0]["finish_reason"], json!("length"));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn engine_crash_fails_the_request_and_health() {
    let ids = think_then_text("thinking hard", "never");
    let b = Bridge::start(&["--script", &script(&ids), "--crash-after-tokens", "3"]).await;
    let (status, doc) = b.post("/v1/chat/completions", &chat_body("hi")).await;
    assert_eq!(status, 502, "{doc}");
    assert!(doc["error"]["message"].as_str().unwrap().contains("exited"));
    let (status, _) = b.get("/health").await;
    assert_eq!(status, 503);
    let (status, _) = b.post("/v1/chat/completions", &chat_body("hi")).await;
    assert_eq!(status, 502);
}

#[tokio::test]
async fn engine_crash_mid_stream_ends_with_an_error_event() {
    let ids = think_then_text("thinking hard", "never");
    let b = Bridge::start(&["--script", &script(&ids), "--crash-after-tokens", "5"]).await;
    let mut body = chat_body("hi");
    body["stream"] = json!(true);
    let (status, events) = b.stream(&body).await;
    assert_eq!(status, 200);
    let last = events.last().unwrap();
    assert_eq!(last["error"]["code"], json!(502), "{events:?}");
    let (status, _) = b.get("/health").await;
    assert_eq!(status, 503);
}

#[tokio::test]
async fn concurrent_requests_run_one_at_a_time_in_order() {
    let mut ids = vec![MM, TEXT];
    ids.extend(bytes("serialised"));
    ids.extend([END, EOS]);
    let b = Bridge::start(&["--script", &script(&ids), "--token-delay-ms", "20"]).await;
    let client = reqwest::Client::new();
    let send = |text: &'static str| {
        let client = client.clone();
        let url = b.url("/v1/chat/completions");
        async move {
            let r = client
                .post(url)
                .json(&chat_body(text))
                .send()
                .await
                .unwrap();
            let status = r.status().as_u16();
            let doc: Value = r.json().await.unwrap();
            (status, doc, Instant::now())
        }
    };
    let first = tokio::spawn(send("first"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = tokio::spawn(send("second"));
    let (s1, d1, t1) = first.await.unwrap();
    let (s2, d2, t2) = second.await.unwrap();
    // Overlapping solo GENs would make the mock answer `ERR ... busy`.
    assert_eq!((s1, s2), (200, 200), "{d1} {d2}");
    assert_eq!(d1["choices"][0]["message"]["content"], json!("serialised"));
    assert_eq!(d2["choices"][0]["message"]["content"], json!("serialised"));
    assert!(t1 < t2);
    let log = b.engine_log();
    let gens: Vec<&str> = log.lines().filter(|l| l.starts_with("< GEN ")).collect();
    assert_eq!(gens.len(), 2, "{log}");
    assert!(!log.contains("busy"));
}

#[tokio::test]
async fn tokenize_detokenize_and_apply_template() {
    let b = Bridge::start(&[]).await;
    let (status, doc) = b
        .post(
            "/tokenize",
            &json!({"content": "Hi<|end_message|>", "add_special": true}),
        )
        .await;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["tokens"], json!([72, 105, END]));
    let (_, doc) = b
        .post(
            "/tokenize",
            &json!({"content": "<|end_message|>", "parse_special": false}),
        )
        .await;
    assert_eq!(
        doc["tokens"].as_array().unwrap().len(),
        "<|end_message|>".len()
    );
    let (_, doc) = b
        .post("/tokenize", &json!({"content": "Hi", "with_pieces": true}))
        .await;
    assert_eq!(
        doc["tokens"],
        json!([{"id": 72, "piece": "H"}, {"id": 105, "piece": "i"}])
    );
    let (status, doc) = b.post("/detokenize", &json!({"tokens": [72, 105]})).await;
    assert_eq!(status, 200);
    assert_eq!(doc["content"], json!("Hi"));
    let (status, _) = b.post("/detokenize", &json!({"tokens": [999_999]})).await;
    assert_eq!(status, 400);

    let (status, doc) = b
        .post(
            "/apply-template",
            &json!({"messages": [{"role": "user", "content": "Bonjour"}],
                    "chat_template_kwargs": {"enable_thinking": false}}),
        )
        .await;
    assert_eq!(status, 200, "{doc}");
    let prompt = doc["prompt"].as_str().unwrap();
    assert!(prompt.contains("<|message_user|>"), "{prompt}");
    assert!(prompt.contains("Bonjour"), "{prompt}");
    // Level 0 without tools: the answer starts as visible text.
    assert!(
        prompt.ends_with("<|message_model|><|content_text|>"),
        "{prompt}"
    );
    // The token count of count_tokens equals what a chat request sends.
    let (_, tokens) = b
        .post(
            "/tokenize",
            &json!({"content": prompt, "add_special": true}),
        )
        .await;
    let mut chat = chat_body("Bonjour");
    chat["chat_template_kwargs"] = json!({"enable_thinking": false});
    chat["max_tokens"] = json!(1);
    let (_, doc) = b.post("/v1/chat/completions", &chat).await;
    assert_eq!(
        doc["usage"]["prompt_tokens"].as_u64().unwrap() as usize,
        tokens["tokens"].as_array().unwrap().len()
    );
    // A template rejection is the client's error.
    let (status, doc) = b
        .post(
            "/apply-template",
            &json!({"messages": [{"role": "wizard", "content": "x"}]}),
        )
        .await;
    assert_eq!(status, 400, "{doc}");
}

#[tokio::test]
async fn models_and_props() {
    let b = Bridge::start(&["--max-context", "8192"]).await;
    let (status, doc) = b.get("/v1/models").await;
    assert_eq!(status, 200);
    assert_eq!(doc["object"], json!("list"));
    assert_eq!(doc["data"][0]["id"], json!("test-model"));
    assert_eq!(doc["data"][0]["meta"]["n_ctx"], json!(8192));
    let (status, doc) = b.get("/props").await;
    assert_eq!(status, 200);
    assert_eq!(doc["default_generation_settings"]["n_ctx"], json!(8192));
    assert!(
        doc["chat_template"]
            .as_str()
            .unwrap()
            .contains("message_model")
    );
}

#[tokio::test]
async fn effort_reaches_the_prompt() {
    let b = Bridge::start(&["--script", "72"]).await;
    let mut body = chat_body("hi");
    body["reasoning_effort"] = json!("high");
    let (status, _) = b.post("/v1/chat/completions", &body).await;
    assert_eq!(status, 200);
    let (_, high) = b
        .post(
            "/apply-template",
            &json!({"messages": [{"role": "user", "content": "hi"}], "reasoning_effort": "high"}),
        )
        .await;
    assert!(high["prompt"].as_str().unwrap().contains("0.9"), "{high}");
    let (_, default) = b
        .post(
            "/apply-template",
            &json!({"messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
    // Strata's default level is low (0.2), with thinking: no text opener at the end.
    let p = default["prompt"].as_str().unwrap();
    assert!(p.contains("0.2"), "{p}");
    assert!(!p.ends_with("<|content_text|>"), "{p}");
    let (status, doc) = b
        .post(
            "/v1/chat/completions",
            &json!({"messages": [{"role": "user", "content": "hi"}], "reasoning_effort": "galaxy-brain"}),
        )
        .await;
    assert_eq!(status, 400, "{doc}");
}

#[tokio::test]
async fn shutdown_quits_the_engine() {
    let b = Bridge::start(&[]).await;
    let (outcome, text) = b.stop().await;
    assert_eq!(outcome, ServeOutcome::Shutdown);
    assert!(text.contains("< QUIT"), "{text}");
}

#[tokio::test]
async fn shutdown_cancels_a_running_request() {
    let mut ids = vec![MM, TEXT];
    ids.extend(std::iter::repeat_n(97, 4000));
    let b = Bridge::start(&["--script", &script(&ids), "--token-delay-ms", "5"]).await;
    let url = b.url("/v1/chat/completions");
    let req = tokio::spawn(async move {
        reqwest::Client::new()
            .post(url)
            .json(&chat_body("hi"))
            .send()
            .await
            .map(|r| r.status().as_u16())
    });
    assert!(b.wait_log("< GEN").await);
    let started = Instant::now();
    let (outcome, text) = b.stop().await;
    assert_eq!(outcome, ServeOutcome::Shutdown);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(text.contains("< STOP"), "{text}");
    // The non-streamed request was answered (with the cancelled reply) or cut off.
    let _ = req.await.unwrap();
}

#[tokio::test]
async fn serve_returns_when_the_engine_fails_to_start() {
    let mut b = Bridge::start_with(&["--crash-on-start"], synthetic_tokenizer(), |c| {
        c.exit_on_engine_failure = Some(Duration::from_millis(100));
    })
    .await;
    match b.join().await {
        ServeOutcome::EngineFailed(why) => assert!(why.contains("did not start"), "{why}"),
        other => panic!("{other:?}"),
    }
}

/// A text reply of `text` followed by a long tail, so a stop string ends it well before the
/// engine would.
fn text_with_tail(text: &str) -> Vec<i32> {
    let mut ids = vec![MM, TEXT];
    ids.extend(bytes(text));
    ids.extend(std::iter::repeat_n(97, 2000));
    ids.extend([END, EOS]);
    ids
}

#[tokio::test]
async fn stop_string_trims_the_answer_and_stops_the_engine() {
    let ids = text_with_tail("Hello END world");
    let b = Bridge::start(&["--script", &script(&ids), "--token-delay-ms", "2"]).await;
    let mut body = chat_body("hi");
    body["stop"] = json!(["NOPE", "END"]);
    let (status, doc) = b.post("/v1/chat/completions", &body).await;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["choices"][0]["message"]["content"], json!("Hello "));
    assert_eq!(doc["choices"][0]["finish_reason"], json!("stop"));
    assert!(b.engine_log().contains("< STOP"), "{}", b.engine_log());
    // Fewer tokens than the script holds: the engine was stopped, not run to the end.
    assert!(doc["usage"]["completion_tokens"].as_u64().unwrap() < ids.len() as u64);
    // The engine drained: the next request runs.
    let mut next = chat_body("again");
    next["max_tokens"] = json!(3);
    let (status, doc) = b.post("/v1/chat/completions", &next).await;
    assert_eq!(status, 200, "{doc}");
}

#[tokio::test]
async fn streamed_stop_split_across_tokens_is_never_sent() {
    // Every byte is one token in the synthetic tokenizer, so `</s>` arrives in four pieces.
    let ids = text_with_tail("abc </x </s> rest");
    let b = Bridge::start(&["--script", &script(&ids), "--token-delay-ms", "2"]).await;
    let mut body = chat_body("hi");
    body["stream"] = json!(true);
    body["stop"] = json!("</s>");
    let (status, events) = b.stream(&body).await;
    assert_eq!(status, 200);
    assert_eq!(events.last(), Some(&json!("[DONE]")));
    let mut content = String::new();
    let mut finish = Vec::new();
    for ev in &events[..events.len() - 1] {
        if let Some(c) = ev["choices"][0]["delta"]["content"].as_str() {
            assert!(
                !c.contains('<') || c.contains("</x"),
                "a stop prefix leaked: {c:?}"
            );
            content.push_str(c);
        }
        if let Some(f) = ev["choices"][0]["finish_reason"].as_str() {
            finish.push(f.to_owned());
        }
    }
    assert_eq!(content, "abc </x ");
    assert_eq!(finish, ["stop"]);
}

#[tokio::test]
async fn stop_strings_ignore_the_reasoning() {
    let ids = think_then_text("think END more", "answer");
    let b = Bridge::start(&["--script", &script(&ids)]).await;
    let mut body = chat_body("hi");
    body["stop"] = json!("END");
    let (status, doc) = b.post("/v1/chat/completions", &body).await;
    assert_eq!(status, 200, "{doc}");
    let m = &doc["choices"][0]["message"];
    assert_eq!(m["reasoning_content"], json!("think END more"));
    assert_eq!(m["content"], json!("answer"));
    assert_eq!(doc["choices"][0]["finish_reason"], json!("stop"));
}
