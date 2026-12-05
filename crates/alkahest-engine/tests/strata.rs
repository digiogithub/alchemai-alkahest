//! The Strata adapter (ALK-US-0154, ADR 0009): the bridge command line, environment, health
//! and timeouts, capabilities, and selection only on request. No engine is run here; the GPU
//! end-to-end run is manual (plan ALK-US-0154, P3 acceptance).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::time::Duration;

use alkahest_engine::{
    ApiDialect, Capability, Engine, EngineError, EngineId, EngineInstall, InstallSource,
    LaunchRequest, Os, Platform, StrataEngine, select_engine,
};
use alkahest_gguf::{ModelFormat, ModelKind};
use alkahest_sysinfo::Accelerator;

const ROOT: &str = "/e/strata/0.1.73-cuda13.0";

fn install(extra: &[&str]) -> EngineInstall {
    EngineInstall {
        engine: EngineId::Strata,
        binary: PathBuf::from(format!("{ROOT}/strata-inkling")),
        version: Some("0.1.73".into()),
        // Unlabelled variant: no CUDA runtime probe on the test machine.
        variant: None,
        root: Some(PathBuf::from(ROOT)),
        library_dirs: vec![PathBuf::from(ROOT)],
        source: InstallSource::Managed,
        extra_args: extra.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn chat() -> LaunchRequest {
    let mut r = LaunchRequest::new(
        "alkahest/unsloth/inkling-2-mini:ud-q4_k_xl-strata",
        "/store/blobs/sha256-e642",
        ModelFormat::Gguf,
        ModelKind::Chat,
    )
    .with_port(7100);
    r.weights_digest = Some("sha256:e642".into());
    r.accelerator = Accelerator::Cuda {
        major: 13,
        minor: 0,
    };
    r
}

fn engine() -> StrataEngine {
    StrataEngine::new()
        .with_bridge("/usr/bin/alkahest")
        .with_tokenizer_cache("/cache/strata/tokenizers")
}

#[test]
fn launch_spec_runs_the_bridge_in_front_of_the_engine() {
    let mut r = chat();
    r.settings.context_length = Some(32768);
    r.vram_experts_bytes = Some(4_169_999_999);
    r.fit_target_mib = Some(5626);
    r.settings.extra_args = Some(vec!["--kv-dtype".into(), "fp8".into()]);
    let spec = engine().prepare(&r, &install(&["--chunk", "512"])).unwrap();
    assert_eq!(spec.engine, EngineId::Strata);
    assert_eq!(spec.program, PathBuf::from("/usr/bin/alkahest"));
    assert_eq!(spec.dialect, ApiDialect::LlamaServer);
    let tok = PathBuf::from("/cache/strata/tokenizers")
        .join("sha256-e642")
        .join("tokenizer.hf.json");
    assert_eq!(
        spec.args_lossy(),
        [
            "__strata-bridge",
            "--host",
            "127.0.0.1",
            "--port",
            "7100",
            "--engine",
            &format!("{ROOT}/strata-inkling"),
            "--tokenizer",
            &tok.to_string_lossy(),
            "--export-from",
            "/store/blobs/sha256-e642",
            "--alias",
            "alkahest/unsloth/inkling-2-mini:ud-q4_k_xl-strata",
            "--ready-timeout",
            "900",
            "--",
            "--native",
            "/store/blobs/sha256-e642",
            "--max-context",
            "32768",
            "--parallel",
            "1",
            "--vram-experts-gb",
            "4.16",
            "--vram-reserve-mib",
            "5626",
            "--draft",
            "off",
            "--chunk",
            "512",
            "--kv-dtype",
            "fp8",
        ]
    );
    // Long load (weights plus expert tiers), and a stop grace above the bridge's 10 s
    // STOP + QUIT wait.
    assert_eq!(spec.health.path, "/health");
    assert!(spec.health.ready.matches(200, "{\"status\":\"ok\"}"));
    assert!(!spec.health.ready.matches(503, "Loading model"));
    assert!(spec.startup_timeout >= Duration::from_secs(900));
    assert!(spec.stop_grace > Duration::from_secs(10));
    assert_eq!(spec.working_dir, Some(PathBuf::from(ROOT)));
    // The bundled cuBLAS / cudart directory leads the library path the bridge passes on.
    let var = alkahest_engine::launch::library_path_var(std::env::consts::OS);
    let value = spec.env.get(var).expect("library path set");
    let first = std::env::split_paths(value).next().unwrap();
    assert_eq!(first, PathBuf::from(ROOT));
}

#[test]
fn defaults_without_scheduler_hints() {
    let spec = engine().prepare(&chat(), &install(&[])).unwrap();
    let args = spec.args_lossy();
    let tail: Vec<&str> = args
        .iter()
        .skip_while(|a| *a != "--")
        .map(String::as_str)
        .collect();
    assert_eq!(
        tail,
        [
            "--",
            "--native",
            "/store/blobs/sha256-e642",
            "--max-context",
            "131072",
            "--parallel",
            "1",
            "--draft",
            "off"
        ]
    );
    assert!(!spec.env.contains_key("STRATA_INK_DRAFTER"));
}

/// A model with a DSpark drafter passes it with `--draft auto` (Strata decides); `draft=on`
/// forces it (`--draft dspark` and `STRATA_INK_DRAFTER=dspark`, without which Strata leaves
/// it dormant when experts spill to RAM); `draft=off` turns all of it off.
#[test]
fn dspark_drafter_is_passed_and_woken() {
    let mut r = chat();
    r.draft_path = Some(PathBuf::from("/store/blobs/sha256-2ec7"));
    let spec = engine().prepare(&r, &install(&[])).unwrap();
    assert!(spec.args_lossy().ends_with(&[
        "--dspark".to_owned(),
        "/store/blobs/sha256-2ec7".to_owned(),
        "--draft".to_owned(),
        "auto".to_owned()
    ]));
    assert!(!spec.env.contains_key("STRATA_INK_DRAFTER"));
    r.settings.draft = Some(true);
    let spec = engine().prepare(&r, &install(&[])).unwrap();
    let args = spec.args_lossy();
    let tail: Vec<&str> = args
        .iter()
        .skip_while(|a| *a != "--parallel")
        .map(String::as_str)
        .collect();
    assert_eq!(
        tail,
        [
            "--parallel",
            "1",
            "--dspark",
            "/store/blobs/sha256-2ec7",
            "--draft",
            "dspark"
        ]
    );
    assert_eq!(
        spec.env
            .get("STRATA_INK_DRAFTER")
            .map(|v| v.to_string_lossy().into_owned()),
        Some("dspark".to_owned())
    );
    r.settings.draft = Some(false);
    let spec = engine().prepare(&r, &install(&[])).unwrap();
    assert!(
        spec.args_lossy()
            .ends_with(&["--draft".to_owned(), "off".to_owned()])
    );
    assert!(!spec.env.contains_key("STRATA_INK_DRAFTER"));
}

#[test]
fn the_tokenizer_cache_is_never_beside_the_weights() {
    let r = chat();
    let tok = engine().tokenizer_path(&r);
    assert!(tok.starts_with("/cache/strata/tokenizers"));
    assert!(!tok.starts_with("/store"));
}

#[test]
fn chat_only_and_gguf_only() {
    let e = engine();
    let caps = e.model_capabilities(&chat());
    assert!(caps.contains(Capability::Chat));
    for missing in [
        Capability::Completion,
        Capability::Embeddings,
        Capability::Logits,
        Capability::Decision,
        Capability::Vision,
        Capability::Tokenize,
    ] {
        assert!(!caps.contains(missing), "{missing}");
    }
    let mut v = chat();
    v.kind = ModelKind::Vision;
    v.projector_path = Some("/store/blobs/sha256-mmproj".into());
    assert!(!e.model_capabilities(&v).contains(Capability::Vision));
    let st = LaunchRequest::new("m", "/m", ModelFormat::Safetensors, ModelKind::Chat);
    assert!(matches!(
        e.prepare(&st, &install(&[])),
        Err(EngineError::UnsupportedFormat { .. })
    ));
}

#[test]
fn selected_only_by_the_engine_setting() {
    let p = Platform {
        os: Os::Linux,
        aarch64: false,
        accelerator: Accelerator::Cuda {
            major: 13,
            minor: 0,
        },
    };
    let mut r = chat();
    assert_eq!(select_engine(&r, &p).unwrap().engine, EngineId::LlamaCpp);
    r.settings.engine = Some("strata".into());
    assert_eq!(select_engine(&r, &p).unwrap().engine, EngineId::Strata);
    r.settings.engine = Some("strata-inkling".into());
    assert_eq!(select_engine(&r, &p).unwrap().engine, EngineId::Strata);
    assert_eq!("strata".parse::<EngineId>().unwrap(), EngineId::Strata);
    assert_eq!(EngineId::Strata.binary_names(), ["strata-inkling"]);
}
