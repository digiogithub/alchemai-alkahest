//! Real-engine smoke test: the bridge in front of `strata-inkling --serve` on a GPU.
//!
//! Opt-in: runs only with `ALKAHEST_TEST_GPU=1` and these paths set:
//!
//! - `ALKAHEST_STRATA_ENGINE`: the `strata-inkling` executable;
//! - `ALKAHEST_STRATA_MODEL`: the model (`.strata` pack or Inkling GGUF), passed as `--native`;
//! - `ALKAHEST_STRATA_TOKENIZER`: its exported `tokenizer.hf.json` (with
//!   `chat_template.jinja` next to it, else the front crate's copy of the template is used).
//!
//! Optional: `ALKAHEST_STRATA_CTX` (`--max-context`, default 16384) and `ALKAHEST_STRATA_ARGS`
//! (extra engine flags, whitespace-separated, for example `--vram-experts-gb 10`). The engine
//! log goes to `target/strata-gpu-smoke.log`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alkahest_strata_bridge::{BridgeConfig, ServeOutcome, SpawnConfig, StderrTarget, load_front};
use serde_json::{Value, json};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

#[tokio::test]
async fn real_engine_answers_through_the_bridge() {
    if std::env::var("ALKAHEST_TEST_GPU").as_deref() != Ok("1") {
        eprintln!("ALKAHEST_TEST_GPU != 1: skipped");
        return;
    }
    let (Some(engine), Some(model), Some(tokenizer)) = (
        env_path("ALKAHEST_STRATA_ENGINE"),
        env_path("ALKAHEST_STRATA_MODEL"),
        env_path("ALKAHEST_STRATA_TOKENIZER"),
    ) else {
        panic!("set ALKAHEST_STRATA_ENGINE, ALKAHEST_STRATA_MODEL and ALKAHEST_STRATA_TOKENIZER");
    };
    let exported = tokenizer
        .parent()
        .map(|d| d.join(alkahest_strata_bridge::EXPORTED_TEMPLATE));
    let template = match exported {
        Some(p) if p.is_file() => p,
        _ => common::template_path(),
    };
    let (tok, tmpl) = load_front(&tokenizer, Some(&template)).unwrap();
    let ctx = std::env::var("ALKAHEST_STRATA_CTX").unwrap_or_else(|_| "16384".into());
    let extra = std::env::var("ALKAHEST_STRATA_ARGS").unwrap_or_default();
    let log = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/strata-gpu-smoke.log");
    let spawn = SpawnConfig::new(engine)
        .arg("--serve")
        .arg("--native")
        .arg(model)
        .arg("--max-context")
        .arg(ctx)
        .args(extra.split_whitespace())
        .stderr(StderrTarget::File(log.clone()));
    let mut cfg = BridgeConfig::new(spawn, Arc::new(tok), Arc::new(tmpl));
    cfg.alias = "inkling-smoke".into();
    cfg.exit_on_engine_failure = None;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(alkahest_strata_bridge::serve(listener, cfg, async move {
        let _ = stop_rx.await;
    }));
    let client = reqwest::Client::new();

    // The first load can take minutes (expert tiers fill before READY).
    let mut ready = false;
    for _ in 0..(15 * 60 * 2) {
        if let Ok(r) = client.get(format!("{base}/health")).send().await
            && r.status() == 200
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(ready, "engine not ready; see {}", log.display());

    // Non-streamed, no thinking.
    let doc: Value = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "messages": [{"role": "user", "content": "Reply with the single word: pong"}],
            "chat_template_kwargs": {"enable_thinking": false},
            "max_tokens": 32,
            "temperature": 0.0,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let content = doc["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");
    eprintln!("answer: {content:?}; timings: {}", doc["timings"]);
    assert!(!content.trim().is_empty(), "{doc}");
    assert!(doc["timings"]["predicted_per_second"].as_f64().unwrap() > 0.0);

    // Streamed, with thinking: reasoning first, then text.
    let text = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "messages": [{"role": "user", "content": "What is 17 * 3? Answer briefly."}],
            "reasoning_effort": "low",
            "max_tokens": 1024,
            "stream": true,
            "stream_options": {"include_usage": true},
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let events = common::parse_sse(&text);
    let reasoning: String = events
        .iter()
        .filter_map(|e| e["choices"][0]["delta"]["reasoning_content"].as_str())
        .collect();
    let answer: String = events
        .iter()
        .filter_map(|e| e["choices"][0]["delta"]["content"].as_str())
        .collect();
    eprintln!("reasoning: {reasoning:?}\nanswer: {answer:?}");
    assert!(answer.contains("51"), "{text}");
    assert_eq!(events.last(), Some(&json!("[DONE]")));

    let _ = stop_tx.send(());
    let outcome = tokio::time::timeout(Duration::from_secs(60), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(outcome, ServeOutcome::Shutdown);
}
