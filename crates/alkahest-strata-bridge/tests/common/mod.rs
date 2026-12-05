//! Shared helpers of the bridge's HTTP tests: a synthetic Inkling tokenizer, the bridge started
//! in-process against the mock engine, and SSE parsing.
//!
//! The synthetic tokenizer is a byte-level BPE with no merges, built in memory: every byte `b`
//! is token `b` (so `"Hi"` is `[72, 105]`), ids 256 to 199,998 are inert fillers and ids
//! 199,999 to 200,057 are added tokens, with Inkling's special tokens at their real ids. It has
//! Inkling's vocabulary size, so `InklingTokenizer` accepts it, and the tests can script the
//! engine's output ids by hand without the 9 MB real tokenizer.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use alkahest_strata_bridge::{
    BridgeConfig, BridgeError, ChatTemplate, InklingTokenizer, ServeOutcome, SpawnConfig,
    StderrTarget,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// The mock engine built by this crate.
pub const MOCK: &str = env!("CARGO_BIN_EXE_strata-bridge-mock-engine");

/// `<|message_model|>`.
pub const MM: i32 = 200_001;
/// `<|content_text|>`.
pub const TEXT: i32 = 200_004;
/// `<|content_model_end_sampling|>`.
pub const EOS: i32 = 200_006;
/// `<|content_thinking|>`.
pub const THINK: i32 = 200_008;
/// `<|end_message|>`.
pub const END: i32 = 200_010;
/// `<|content_invoke_tool_json|>`.
pub const TOOL_JSON: i32 = 200_049;

/// Inkling's special tokens with their ids (as in `alkahest_strata_front::special::KNOWN`).
const SPECIALS: &[(&str, u32)] = &[
    ("<|endoftext|>", 199_999),
    ("<|message_user|>", 200_000),
    ("<|message_model|>", 200_001),
    ("<|message_system|>", 200_002),
    ("<|message_tool|>", 200_003),
    ("<|content_text|>", 200_004),
    ("<|content_image|>", 200_005),
    ("<|content_model_end_sampling|>", 200_006),
    ("<|content_thinking|>", 200_008),
    ("<|end_message|>", 200_010),
    ("<|content_tool_error|>", 200_022),
    ("<|content_xml|>", 200_024),
    ("<|begin_of_text|>", 200_028),
    ("<|content_invoke_tool_json|>", 200_049),
    ("<|unused_200054|>", 200_054),
    ("<|content_invoke_tool_text|>", 200_057),
];

/// GPT-2's byte-level alphabet: the character standing for byte `b`.
fn byte_char(b: u8) -> char {
    let printable = |x: u8| matches!(x, b'!'..=b'~' | 0xA1..=0xAC | 0xAE..=0xFF);
    if printable(b) {
        return char::from(b);
    }
    let n = (0..b).filter(|x| !printable(*x)).count() as u32;
    char::from_u32(256 + n).unwrap()
}

/// The synthetic `tokenizer.hf.json`.
fn synthetic_tokenizer_json() -> String {
    let mut vocab = serde_json::Map::new();
    for b in 0..=255u8 {
        vocab.insert(byte_char(b).to_string(), json!(b));
    }
    for id in 256..199_999u32 {
        vocab.insert(format!("<filler_{id}>"), json!(id));
    }
    let mut added = Vec::new();
    for id in 199_999..200_058u32 {
        let content = SPECIALS
            .iter()
            .find(|(_, i)| *i == id)
            .map_or_else(|| format!("<|reserved_{id}|>"), |(t, _)| (*t).to_owned());
        added.push(json!({
            "id": id, "content": content, "single_word": false, "lstrip": false,
            "rstrip": false, "normalized": false, "special": true,
        }));
    }
    json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": added,
        "normalizer": null,
        "pre_tokenizer": {"type": "ByteLevel", "add_prefix_space": false, "trim_offsets": true, "use_regex": true},
        "post_processor": null,
        "decoder": {"type": "ByteLevel", "add_prefix_space": false, "trim_offsets": true, "use_regex": true},
        "model": {
            "type": "BPE", "dropout": null, "unk_token": null,
            "continuing_subword_prefix": null, "end_of_word_suffix": null,
            "fuse_unk": false, "byte_fallback": false, "ignore_merges": false,
            "vocab": vocab, "merges": [],
        },
    })
    .to_string()
}

/// The synthetic tokenizer, built once per test binary.
pub fn synthetic_tokenizer() -> Arc<InklingTokenizer> {
    static TOK: OnceLock<Arc<InklingTokenizer>> = OnceLock::new();
    Arc::clone(TOK.get_or_init(|| {
        Arc::new(InklingTokenizer::from_bytes(synthetic_tokenizer_json().as_bytes()).unwrap())
    }))
}

/// Inkling's chat template, from the front crate's test data.
pub fn template_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../alkahest-strata-front/tests/data/inkling_chat_template.jinja")
}

/// The chat template.
pub fn template() -> Arc<ChatTemplate> {
    Arc::new(ChatTemplate::from_file(template_path()).unwrap())
}

/// Ids of `text` in the synthetic tokenizer: its bytes.
pub fn bytes(text: &str) -> Vec<i32> {
    text.bytes().map(i32::from).collect()
}

/// A `--script` value.
pub fn script(ids: &[i32]) -> String {
    ids.iter().map(i32::to_string).collect::<Vec<_>>().join(",")
}

/// A thinking turn then a text turn then the end of sampling.
pub fn think_then_text(thinking: &str, text: &str) -> Vec<i32> {
    let mut ids = vec![MM, THINK];
    ids.extend(bytes(thinking));
    ids.extend([END, MM, TEXT]);
    ids.extend(bytes(text));
    ids.extend([END, EOS]);
    ids
}

/// A bridge serving in this process.
pub struct Bridge {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    /// The engine's stderr; the mock writes every command it receives (`< LINE`).
    pub log: PathBuf,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<Result<ServeOutcome, BridgeError>>>,
    _dir: tempfile::TempDir,
}

impl Bridge {
    /// Starts the bridge in front of the mock engine with `mock_args` and the synthetic
    /// tokenizer; `tweak` adjusts the configuration. Does not wait for READY.
    pub async fn start_with(
        mock_args: &[&str],
        tokenizer: Arc<InklingTokenizer>,
        tweak: impl FnOnce(&mut BridgeConfig),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("engine.log");
        let engine = SpawnConfig::new(MOCK)
            .arg("--serve")
            .arg("--echo-commands")
            .args(mock_args.iter().copied())
            .stderr(StderrTarget::File(log.clone()))
            .ready_timeout(Duration::from_secs(20))
            .drain_timeout(Duration::from_secs(10));
        let mut cfg = BridgeConfig::new(engine, tokenizer, template());
        cfg.alias = "test-model".into();
        cfg.exit_on_engine_failure = None;
        cfg.monitor_interval = Duration::from_millis(50);
        cfg.engine_stop_timeout = Duration::from_secs(5);
        tweak(&mut cfg);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(alkahest_strata_bridge::serve(listener, cfg, async move {
            let _ = rx.await;
        }));
        Self {
            base,
            log,
            shutdown: Some(tx),
            task: Some(task),
            _dir: dir,
        }
    }

    /// [`Bridge::start_with`] with the synthetic tokenizer and default settings, waiting for
    /// READY.
    pub async fn start(mock_args: &[&str]) -> Self {
        let b = Self::start_with(mock_args, synthetic_tokenizer(), |_| {}).await;
        b.wait_ready().await;
        b
    }

    /// Polls `/health` until it answers 200.
    pub async fn wait_ready(&self) {
        let client = reqwest::Client::new();
        for _ in 0..400 {
            if let Ok(r) = client.get(self.url("/health")).send().await
                && r.status() == 200
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the bridge never became ready");
    }

    /// A URL on the bridge.
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// POSTs JSON; returns the status and the parsed body.
    pub async fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let r = reqwest::Client::new()
            .post(self.url(path))
            .json(body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    /// GETs JSON; returns the status and the parsed body.
    pub async fn get(&self, path: &str) -> (u16, Value) {
        let r = reqwest::get(self.url(path)).await.unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    /// POSTs a streamed chat request and returns every SSE payload (`[DONE]` as a string).
    pub async fn stream(&self, body: &Value) -> (u16, Vec<Value>) {
        let r = reqwest::Client::new()
            .post(self.url("/v1/chat/completions"))
            .json(body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, parse_sse(&text))
    }

    /// What the engine has been sent so far.
    pub fn engine_log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Waits until the engine log contains `needle`.
    pub async fn wait_log(&self, needle: &str) -> bool {
        for _ in 0..400 {
            if self.engine_log().contains(needle) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }

    /// Fires the shutdown, waits for `serve` to return, and returns its outcome with the
    /// engine log (read before the temporary directory goes away).
    pub async fn stop(mut self) -> (ServeOutcome, String) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let outcome = self.join().await;
        (outcome, self.engine_log())
    }

    /// Waits for `serve` to return by itself.
    pub async fn join(&mut self) -> ServeOutcome {
        let task = self.task.take().unwrap();
        tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .expect("serve did not return")
            .unwrap()
            .unwrap()
    }
}

/// The `data:` payloads of an SSE body.
pub fn parse_sse(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| serde_json::from_str(p).unwrap_or_else(|_| Value::String(p.to_owned())))
        .collect()
}

/// A one-message chat body.
pub fn chat_body(text: &str) -> Value {
    json!({"model": "x", "messages": [{"role": "user", "content": text}]})
}
