//! The bridge with Inkling's real tokenizer (`ALKAHEST_STRATA_TOKENIZER` = the
//! `tokenizer.hf.json` that `strata-inkling --export-tokenizer` writes) against the mock engine.
//! Skipped when the variable is unset: the 9 MB file is not in the repository.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use alkahest_strata_bridge::InklingTokenizer;
use common::{Bridge, END, EOS, MM, TEXT, chat_body, script};
use serde_json::json;

fn tokenizer() -> Option<Arc<InklingTokenizer>> {
    let path = PathBuf::from(std::env::var_os("ALKAHEST_STRATA_TOKENIZER")?);
    Some(Arc::new(InklingTokenizer::from_file(path).unwrap()))
}

#[tokio::test]
async fn real_tokenizer_round_trip_and_prompt_count() {
    let Some(tok) = tokenizer() else {
        eprintln!("ALKAHEST_STRATA_TOKENIZER unset: skipped");
        return;
    };
    let b = Bridge::start_with(&["--script", "0"], Arc::clone(&tok), |_| {}).await;
    b.wait_ready().await;

    let (status, doc) = b
        .post(
            "/tokenize",
            &json!({"content": "Hello, world! ¿Qué tal? 你好"}),
        )
        .await;
    assert_eq!(status, 200, "{doc}");
    let ids = doc["tokens"].clone();
    let (_, back) = b.post("/detokenize", &json!({"tokens": ids})).await;
    assert_eq!(back["content"], json!("Hello, world! ¿Qué tal? 你好"));

    // Anthropic count_tokens (apply-template + tokenize) agrees with what chat sends.
    let messages = json!([{"role": "system", "content": "Be brief."},
                          {"role": "user", "content": "What is 2+2?"}]);
    let (_, rendered) = b
        .post("/apply-template", &json!({"messages": messages}))
        .await;
    let (_, counted) = b
        .post(
            "/tokenize",
            &json!({"content": rendered["prompt"], "add_special": true}),
        )
        .await;
    let (status, doc) = b
        .post(
            "/v1/chat/completions",
            &json!({"messages": messages, "max_tokens": 1}),
        )
        .await;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(
        doc["usage"]["prompt_tokens"].as_u64().unwrap() as usize,
        counted["tokens"].as_array().unwrap().len()
    );
}

#[tokio::test]
async fn real_tokenizer_decodes_scripted_text() {
    let Some(tok) = tokenizer() else {
        eprintln!("ALKAHEST_STRATA_TOKENIZER unset: skipped");
        return;
    };
    let text = "Bonjour, ça va? 🙂";
    let mut ids = vec![MM, TEXT];
    ids.extend(
        tok.encode(text, false)
            .unwrap()
            .into_iter()
            .map(|id| i32::try_from(id).unwrap()),
    );
    ids.extend([END, EOS]);
    let b = Bridge::start_with(&["--script", &script(&ids)], tok, |_| {}).await;
    b.wait_ready().await;
    let mut body = chat_body("hi");
    body["stream"] = json!(true);
    let (status, events) = b.stream(&body).await;
    assert_eq!(status, 200);
    let content: String = events
        .iter()
        .filter_map(|e| e["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(content, text);
}
