//! Pull of a LookAtMyQuant pack (ALK-US-0164) against a mock Hub: the whole repository root
//! plus its MTP companion in one snapshot, pinned revisions, and refusal of unknown formats.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use alkahest_fetch::FetchConfig;
use alkahest_gguf::{ModelFormat, ModelKind};
use alkahest_hf::lamq::QWEN4_MTP_REPO;
use alkahest_hf::pull::{HfPullError, pull_hf};
use alkahest_hf::{HfClient, Token};
use alkahest_pull::Transfer;
use alkahest_store::{AlkahestStore, Catalog, Digest, HfRef, ModelSource};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const PACK: &str = "lamq/Qwen4-pack";
const PACK_REV: &str = "f9d2eeb9b959548dea5b3d3634046c222d4bb7ae";
const MTP_REV: &str = "1111111111111111111111111111111111111111";

type Files = Vec<(&'static str, Vec<u8>, bool)>;

fn pack_files(format: &str) -> Files {
    vec![
        (".gitattributes", b"*.bin lfs".to_vec(), false),
        ("README.md", b"# pack".to_vec(), false),
        (
            "manifest.json",
            format!(r#"{{"format":"{format}","tier":"stage4_distilled2bit","model":"Qwen/Qwen4-35B-A3B","ram_weights_gb":11.354}}"#)
                .into_bytes(),
            false,
        ),
        (
            "config.json",
            br#"{"model_type":"qwen4_moe","vision_config":{},"text_config":{"model_type":"qwen4_moe_text","max_position_embeddings":1048576,"hidden_size":2048}}"#.to_vec(),
            false,
        ),
        ("chat_template.jinja", b"{{ messages }}".to_vec(), false),
        ("generation_config.json", br#"{"temperature":0.6}"#.to_vec(), false),
        ("tokenizer.json", br#"{"model":{}}"#.to_vec(), false),
        ("layer_00_meta.json", br#"{"layer_idx":0}"#.to_vec(), false),
        ("layer_00_packed.safetensors", vec![1; 256], true),
        ("layer_00_cold.bin", vec![2; 512], true),
        ("ple_ngram.bin", vec![3; 128], true),
    ]
}

fn mtp_files() -> Files {
    vec![
        ("README.md", b"# mtp".to_vec(), false),
        (
            "manifest.json",
            br#"{"format":"qwen4-mtp"}"#.to_vec(),
            false,
        ),
        ("layer_00_packed.safetensors", vec![9; 64], true),
    ]
}

async fn mount_repo(
    server: &MockServer,
    repo: &str,
    rev: &str,
    files: Files,
    log: &Arc<Mutex<Vec<String>>>,
) {
    let siblings: Vec<_> = files
        .iter()
        .map(|(name, bytes, lfs)| {
            if *lfs {
                serde_json::json!({"rfilename": name, "size": bytes.len(),
                    "lfs": {"sha256": Digest::of(bytes).hex(), "size": bytes.len(), "pointerSize": 134}})
            } else {
                serde_json::json!({"rfilename": name, "size": bytes.len()})
            }
        })
        .collect();
    let info = serde_json::json!({
        "id": repo, "sha": rev, "gated": false, "private": false,
        "pipeline_tag": "image-text-to-text", "library_name": "mlx",
        "siblings": siblings,
    });
    Mock::given(method("GET"))
        .and(path(format!("/api/models/{repo}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(info))
        .mount(server)
        .await;
    for (name, body, _) in files {
        let log = log.clone();
        let entry = format!("{repo}/{name}");
        Mock::given(method("GET"))
            .and(path(format!("/{repo}/resolve/{rev}/{name}")))
            .respond_with(move |_: &Request| {
                log.lock().unwrap().push(entry.clone());
                ResponseTemplate::new(200).set_body_bytes(body.clone())
            })
            .mount(server)
            .await;
    }
}

async fn hub(format: &str) -> (MockServer, Arc<Mutex<Vec<String>>>) {
    let server = MockServer::start().await;
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    mount_repo(&server, PACK, PACK_REV, pack_files(format), &log).await;
    mount_repo(&server, QWEN4_MTP_REPO, MTP_REV, mtp_files(), &log).await;
    (server, log)
}

fn transfer(store: &AlkahestStore) -> Transfer {
    Transfer::new(
        store.clone(),
        reqwest::Client::new(),
        FetchConfig::default(),
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn whole_pack_is_pulled_with_its_mtp_companion() {
    let (server, log) = hub("qwen4-packed-1").await;
    let client = HfClient::new(&server.uri(), Token::new("t")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = AlkahestStore::open(dir.path()).unwrap();
    let hf: HfRef = format!("hf.co/{PACK}").parse().unwrap();

    let out = pull_hf(&transfer(&store), &client, &hf, None)
        .await
        .unwrap();
    assert_eq!(out.name.to_string(), format!("hf.co/{PACK}:lamq"));
    assert_eq!(out.revision, PACK_REV);
    assert_eq!(
        out.files,
        [
            "chat_template.jinja",
            "config.json",
            "generation_config.json",
            "layer_00_cold.bin",
            "layer_00_meta.json",
            "layer_00_packed.safetensors",
            "manifest.json",
            "ple_ngram.bin",
            "tokenizer.json",
            "mtp/layer_00_packed.safetensors",
            "mtp/manifest.json",
        ]
    );
    // Companion files come from the companion repository at its own pinned revision; the
    // model cards and dotfiles are never fetched as files of the snapshot.
    let log = log.lock().unwrap().clone();
    assert!(log.contains(&format!("{QWEN4_MTP_REPO}/layer_00_packed.safetensors")));
    assert!(!log.iter().any(|f| f.ends_with("/.gitattributes")));

    let entry = store.get(&out.name).unwrap().unwrap();
    let folder = entry.weights_path().unwrap();
    for (name, bytes, _) in pack_files("qwen4-packed-1") {
        if out.files.iter().any(|f| f == name) {
            assert_eq!(std::fs::read(folder.join(name)).unwrap(), bytes, "{name}");
        }
    }
    assert_eq!(
        std::fs::read(folder.join("mtp/layer_00_packed.safetensors")).unwrap(),
        vec![9; 64]
    );
    let cfg = entry.config.clone().unwrap();
    assert_eq!(cfg.model_format, "lamq");
    assert_eq!(cfg.file_type, "stage4_distilled2bit");
    assert!(!cfg.capabilities.iter().any(|c| c == "vision"));
    assert_eq!(cfg.extra["lamq_format"], "qwen4-packed-1");

    let catalog = Catalog::new(store.clone(), None, None);
    let e = catalog.resolve(&format!("hf.co/{PACK}:lamq")).unwrap();
    assert_eq!(e.info.format, ModelFormat::Lamq);
    assert_eq!(e.info.kind, ModelKind::Chat);
    assert_eq!(e.info.default_engine(), "lamq");
}

#[tokio::test]
async fn split_pack_is_pulled_without_a_drafter() {
    let (server, log) = hub("qwen4-packed-1-split").await;
    let client = HfClient::new(&server.uri(), Token::new("t")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = AlkahestStore::open(dir.path()).unwrap();
    let hf: HfRef = format!("hf.co/{PACK}").parse().unwrap();

    let out = pull_hf(&transfer(&store), &client, &hf, None)
        .await
        .unwrap();
    assert!(!out.files.iter().any(|f| f.starts_with("mtp/")));
    assert!(
        !log.lock()
            .unwrap()
            .iter()
            .any(|f| f.starts_with(QWEN4_MTP_REPO))
    );
}

#[tokio::test]
async fn unknown_pack_formats_are_refused_before_downloading_weights() {
    let (server, log) = hub("turbo4-packed-1").await;
    let client = HfClient::new(&server.uri(), Token::new("t")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = AlkahestStore::open(dir.path()).unwrap();
    let hf: HfRef = format!("hf.co/{PACK}").parse().unwrap();

    let err = pull_hf(&transfer(&store), &client, &hf, None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, HfPullError::UnsupportedLamq { format, .. } if format == "turbo4-packed-1"),
        "{err}"
    );
    assert_eq!(*log.lock().unwrap(), [format!("{PACK}/manifest.json")]);
}
