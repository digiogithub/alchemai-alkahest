//! The LookAtMyQuant `lamq` adapter (ALK-US-0164, ALK-SP-0003.R2): argument list, drafter and
//! n-gram companions, offline environment, platform rules and automatic selection.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use alkahest_engine::{
    Engine, EngineError, EngineId, EngineInstall, InstallSource, LamqEngine, LaunchRequest, Os,
    Platform, SelectionReason, select_engine,
};
use alkahest_gguf::{ModelFormat, ModelKind};
use alkahest_sysinfo::Accelerator;

const CUDA: Accelerator = Accelerator::Cuda {
    major: 13,
    minor: 0,
};

fn install() -> EngineInstall {
    EngineInstall {
        engine: EngineId::Lamq,
        binary: PathBuf::from("/e/lamq/0.7.0-42cd339-cuda13.0/bin/lamq"),
        version: Some("0.7.0-42cd339".into()),
        variant: Some("cuda13.0".into()),
        root: Some(PathBuf::from("/e/lamq/0.7.0-42cd339-cuda13.0")),
        library_dirs: vec![],
        source: InstallSource::Managed,
        extra_args: vec![],
    }
}

/// A pack directory, with the `mtp/` and `ple/` companions when asked.
fn pack(mtp: bool, ple: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("manifest.json"),
        r#"{"format":"qwen4-packed-1","ram_weights_gb":11.354}"#,
    )
    .unwrap();
    for (on, sub) in [(mtp, "mtp"), (ple, "ple")] {
        if on {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
    }
    dir
}

fn chat(dir: &Path) -> LaunchRequest {
    let mut r = LaunchRequest::new(
        "hf.co/org/pack:lamq",
        dir,
        ModelFormat::Lamq,
        ModelKind::Chat,
    )
    .with_port(8001);
    r.accelerator = CUDA;
    r
}

fn args(r: &LaunchRequest) -> Vec<String> {
    LamqEngine.prepare(r, &install()).unwrap().args_lossy()
}

fn pair(a: &[String], flag: &str) -> Option<String> {
    a.iter().position(|x| x == flag).map(|i| a[i + 1].clone())
}

#[test]
fn command_line_serves_the_snapshot_offline() {
    let dir = pack(true, false);
    let mut r = chat(dir.path());
    r.settings.context_length = Some(32_768);
    r.settings.reasoning_effort = Some("low".into());
    r.settings.temperature = Some(0.6);
    r.settings.top_p = Some(0.95);
    r.settings.top_k = Some(20);
    r.settings.seed = Some(7);
    r.settings.max_tokens = Some(4096);
    r.settings.draft_max = Some(3);
    r.settings.extra_args = Some(vec!["--router-mode".into(), "fast".into()]);
    let spec = LamqEngine.prepare(&r, &install()).unwrap();
    let a = spec.args_lossy();
    assert_eq!(a[0], "serve");
    assert_eq!(a[1], dir.path().to_string_lossy());
    assert_eq!(pair(&a, "--port").as_deref(), Some("8001"));
    assert_eq!(pair(&a, "--device").as_deref(), Some("cuda"));
    assert_eq!(
        pair(&a, "--model-id").as_deref(),
        Some("hf.co/org/pack:lamq")
    );
    assert_eq!(pair(&a, "--context").as_deref(), Some("32768"));
    assert_eq!(
        pair(&a, "--drafter"),
        Some(dir.path().join("mtp").to_string_lossy().into_owned())
    );
    assert_eq!(pair(&a, "--draft-block-size").as_deref(), Some("3"));
    assert_eq!(pair(&a, "--reasoning-effort").as_deref(), Some("low"));
    assert_eq!(pair(&a, "--temp").as_deref(), Some("0.6"));
    assert_eq!(pair(&a, "--top-p").as_deref(), Some("0.95"));
    assert_eq!(pair(&a, "--top-k").as_deref(), Some("20"));
    assert_eq!(pair(&a, "--seed").as_deref(), Some("7"));
    assert_eq!(pair(&a, "--max-tokens").as_deref(), Some("4096"));
    // Per-model extra arguments come last, so they can refine anything above.
    assert_eq!(&a[a.len() - 2..], ["--router-mode", "fast"]);
    assert!(!a.iter().any(|x| x == "--ple-table"));
    for k in ["HF_HUB_OFFLINE", "TRANSFORMERS_OFFLINE"] {
        assert_eq!(
            spec.env
                .get(k)
                .map(|v| v.to_string_lossy().into_owned())
                .as_deref(),
            Some("1")
        );
    }
    assert_eq!(spec.health.path, "/health");
    assert_eq!(spec.dialect, alkahest_engine::ApiDialect::LamqOpenAi);
}

#[test]
fn drafter_follows_the_draft_setting() {
    let with = pack(true, false);
    let mut r = chat(with.path());
    assert!(args(&r).iter().any(|x| x == "--drafter"));
    r.settings.draft = Some(false);
    r.settings.draft_max = Some(3);
    let a = args(&r);
    assert!(a.iter().any(|x| x == "--no-mtp"));
    assert!(
        !a.iter()
            .any(|x| x == "--drafter" || x == "--draft-block-size")
    );

    let without = pack(false, false);
    let mut r = chat(without.path());
    let a = args(&r);
    assert!(!a.iter().any(|x| x == "--drafter" || x == "--no-mtp"));
    r.settings.draft = Some(true);
    assert!(matches!(
        LamqEngine.prepare(&r, &install()),
        Err(EngineError::InvalidEngineSetting { .. })
    ));
}

#[test]
fn bundled_ngram_table_companion_is_passed() {
    let dir = pack(false, true);
    let a = args(&chat(dir.path()));
    assert_eq!(
        pair(&a, "--ple-table"),
        Some(dir.path().join("ple").to_string_lossy().into_owned())
    );
}

#[test]
fn global_kv_accepts_only_the_runtime_formats() {
    let dir = pack(false, false);
    let mut r = chat(dir.path());
    r.settings.kv_cache_type_k = Some("Q8_0".into());
    assert_eq!(pair(&args(&r), "--global-kv").as_deref(), Some("q8_0"));
    r.settings.kv_cache_type_k = Some("q5_1".into());
    assert!(LamqEngine.prepare(&r, &install()).is_err());
}

#[test]
fn device_is_cuda_or_mlx_and_nothing_else() {
    let dir = pack(false, false);
    let mut r = chat(dir.path());
    r.accelerator = Accelerator::Metal;
    assert_eq!(pair(&args(&r), "--device").as_deref(), Some("mlx"));
    for acc in [Accelerator::Cpu, Accelerator::Vulkan, Accelerator::Rocm] {
        r.accelerator = acc;
        assert!(matches!(
            LamqEngine.prepare(&r, &install()),
            Err(EngineError::UnsupportedPlatform { .. })
        ));
    }
}

#[test]
fn only_lamq_packs_and_only_chat() {
    let dir = pack(false, false);
    let mut r = chat(dir.path());
    r.format = ModelFormat::Safetensors;
    assert!(LamqEngine.prepare(&r, &install()).is_err());
    let caps = LamqEngine.capabilities();
    assert!(caps.contains(alkahest_engine::Capability::Chat));
    assert!(!caps.contains(alkahest_engine::Capability::Completion));
    assert!(!caps.contains(alkahest_engine::Capability::Embeddings));
}

#[test]
fn packs_select_lamq_where_it_runs() {
    let p = |os, aarch64, accelerator| Platform {
        os,
        aarch64,
        accelerator,
    };
    let r = LaunchRequest::new("m", "/m", ModelFormat::Lamq, ModelKind::Chat);
    for ok in [
        p(Os::Linux, false, CUDA),
        p(Os::MacOs, true, Accelerator::Metal),
    ] {
        let c = select_engine(&r, &ok).unwrap();
        assert_eq!(c.engine, EngineId::Lamq);
        assert_eq!(c.reason, SelectionReason::Lamq);
    }
    for bad in [
        p(Os::Windows, false, CUDA),
        p(Os::Linux, false, Accelerator::Rocm),
        p(Os::Linux, false, Accelerator::Cpu),
        p(Os::MacOs, false, Accelerator::Metal),
    ] {
        assert!(matches!(
            select_engine(&r, &bad),
            Err(EngineError::UnsupportedPlatform {
                engine: EngineId::Lamq,
                ..
            })
        ));
    }
    // A GGUF model never lands on lamq by itself.
    let gguf = LaunchRequest::new("m", "/m.gguf", ModelFormat::Gguf, ModelKind::Chat);
    assert_ne!(
        select_engine(&gguf, &p(Os::Linux, false, CUDA))
            .unwrap()
            .engine,
        EngineId::Lamq
    );
}
