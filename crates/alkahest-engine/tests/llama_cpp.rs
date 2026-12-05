//! The llama-server adapter (ALK-US-0025, ALK-SP-0003.R2, ALK-SP-0010.R2): argument lists, and
//! an opt-in end-to-end run against a real CPU `llama-server` (`ALKAHEST_TEST_ENGINE=1`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use alkahest_engine::{
    Engine, EngineError, EngineId, EngineInstall, InstallSource, LaunchRequest, LlamaCppEngine,
    TemplateSource, template_source,
};
use alkahest_gguf::{ModelFormat, ModelKind};
use alkahest_sysinfo::Accelerator;

fn install(extra: &[&str]) -> EngineInstall {
    EngineInstall {
        engine: EngineId::LlamaCpp,
        binary: PathBuf::from("/e/llama-server"),
        version: Some("b11669".into()),
        variant: Some("cpu".into()),
        root: Some(PathBuf::from("/e")),
        library_dirs: vec![PathBuf::from("/e")],
        source: InstallSource::Managed,
        extra_args: extra.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn chat() -> LaunchRequest {
    LaunchRequest::new("m:1", "/m/m.gguf", ModelFormat::Gguf, ModelKind::Chat).with_port(5000)
}

fn args(req: &LaunchRequest) -> Vec<String> {
    LlamaCppEngine::model_args(req).unwrap()
}

fn pair(a: &[String], flag: &str) -> Option<String> {
    a.iter().position(|x| x == flag).map(|i| a[i + 1].clone())
}

#[test]
fn full_argument_list_in_order() {
    let mut r = chat();
    r.projector_path = Some("/m/proj.gguf".into());
    r.num_parallel = Some(2);
    r.threads = Some(6);
    r.settings.context_length = Some(4096);
    r.settings.gpu_layers = Some(-1);
    r.settings.flash_attention = Some(false);
    r.settings.kv_cache_type_k = Some("q8_0".into());
    r.settings.kv_cache_type_v = Some("q4_0".into());
    r.settings.temperature = Some(0.7);
    r.settings.top_k = Some(20);
    r.settings.max_tokens = Some(128);
    r.settings.seed = Some(7);
    let a = args(&r);
    assert_eq!(
        a,
        [
            "-m",
            "/m/m.gguf",
            "--mmproj",
            "/m/proj.gguf",
            "--alias",
            "m:1",
            // 2 slots of 4096 tokens each.
            "-c",
            "8192",
            "-np",
            "2",
            "-ngl",
            "999",
            "-fa",
            "off",
            "--cache-type-k",
            "q8_0",
            "--cache-type-v",
            "q4_0",
            "-t",
            "6",
            "--jinja",
            "--temp",
            "0.7",
            "--top-k",
            "20",
            "-n",
            "128",
            "-s",
            "7",
            "--no-webui",
            "--metrics",
            "--slots",
        ]
    );
}

#[test]
fn cpu_defaults_pass_nothing_optional() {
    let a = args(&chat());
    assert!(pair(&a, "-ngl").is_none());
    assert!(pair(&a, "-c").is_none());
    assert!(pair(&a, "-np").is_none());
    assert!(!a.contains(&"--embeddings".to_string()));
    let mut gpu = chat();
    gpu.accelerator = Accelerator::Cuda {
        major: 12,
        minor: 4,
    };
    // Automatic offload on a GPU: llama.cpp's `--fit` places the model (ALK-US-0156).
    let a = args(&gpu);
    assert!(pair(&a, "-ngl").is_none(), "{a:?}");
    assert_eq!(pair(&a, "--fit").as_deref(), Some("on"));
    assert!(pair(&a, "--fit-target").is_none());
    gpu.fit_target_mib = Some(4608);
    assert_eq!(pair(&args(&gpu), "--fit-target").as_deref(), Some("4608"));
    gpu.settings.gpu_layers = Some(12);
    let a = args(&gpu);
    assert_eq!(pair(&a, "-ngl").as_deref(), Some("12"));
    assert!(
        pair(&a, "--fit").is_none(),
        "an explicit count is not refitted: {a:?}"
    );
}

/// `moe_cache` decides where the experts go, so the rest of the model is offloaded whole
/// instead of being refitted.
#[test]
fn moe_cache_offloads_everything_else() {
    let mut gpu = chat();
    gpu.accelerator = Accelerator::Cuda {
        major: 12,
        minor: 4,
    };
    gpu.settings.moe_cache = Some("8192".into());
    let a = args(&gpu);
    assert_eq!(pair(&a, "-ngl").as_deref(), Some("999"));
    assert!(pair(&a, "--fit").is_none(), "{a:?}");
}

#[test]
fn embedding_and_rerank_kinds() {
    let e = LaunchRequest::new("e", "/m/e.gguf", ModelFormat::Gguf, ModelKind::Embeddings);
    let a = args(&e);
    assert!(a.contains(&"--embeddings".to_string()));
    assert!(!a.contains(&"--jinja".to_string()));
    // A pooled input must fit one micro-batch: llama-server's 512 default is too small.
    assert_eq!(pair(&a, "-ub").as_deref(), Some("8192"));
    assert_eq!(pair(&a, "-b").as_deref(), Some("8192"));
    let mut e2 = e.clone();
    e2.settings.context_length = Some(2048);
    assert_eq!(pair(&args(&e2), "-ub").as_deref(), Some("2048"));
    let r = LaunchRequest::new("r", "/m/r.gguf", ModelFormat::Gguf, ModelKind::Rerank);
    let a = args(&r);
    assert!(a.contains(&"--reranking".to_string()));
    assert_eq!(pair(&a, "--pooling").as_deref(), Some("rank"));
    assert_eq!(pair(&a, "-ub").as_deref(), Some("8192"));
    assert!(!a.contains(&"--jinja".to_string()));
}

#[test]
fn decision_kind_gets_slots_unified_kv_and_no_prompt_cache() {
    let mut d = LaunchRequest::new(
        "tev1:0.8b",
        "/m/d.gguf",
        ModelFormat::Gguf,
        ModelKind::Decision,
    );
    d.settings.context_length = Some(2048);
    let a = args(&d);
    assert_eq!(pair(&a, "-np").as_deref(), Some("16"));
    assert_eq!(pair(&a, "-c").as_deref(), Some("32768"));
    assert!(a.contains(&"--kv-unified".to_string()));
    assert_eq!(pair(&a, "--cache-ram").as_deref(), Some("0"));
    // The chat template still renders scoring prompts.
    assert!(a.contains(&"--jinja".to_string()));
    // A scheduler choice wins over the default slot count.
    d.num_parallel = Some(4);
    assert_eq!(pair(&args(&d), "-np").as_deref(), Some("4"));
    // Other kinds are unchanged.
    let c = args(&chat());
    assert!(!c.contains(&"--kv-unified".to_string()) && pair(&c, "--cache-ram").is_none());
}

/// ADR 0001 flag table: GGUF template, override file, override string, Go template matched
/// to a built-in.
#[test]
fn template_precedence_follows_adr_0001() {
    // GGUF template: only --jinja (+ kwargs).
    let mut r = chat();
    r.settings
        .chat_template_kwargs
        .insert("enable_thinking".into(), serde_json::Value::Bool(true));
    let a = args(&r);
    assert_eq!(template_source(&r), TemplateSource::Gguf);
    assert!(a.contains(&"--jinja".to_string()));
    assert!(pair(&a, "--chat-template").is_none());
    assert_eq!(
        pair(&a, "--chat-template-kwargs").as_deref(),
        Some(r#"{"enable_thinking":true}"#)
    );

    // Matched built-in from a Go template.
    r.builtin_template = Some("chatml".into());
    let a = args(&r);
    assert_eq!(template_source(&r).label(), "builtin:chatml");
    let j = a.iter().position(|x| x == "--jinja").unwrap();
    let t = a.iter().position(|x| x == "--chat-template").unwrap();
    assert!(j < t, "--jinja must precede --chat-template");
    assert_eq!(a[t + 1], "chatml");

    // Inline override beats the built-in.
    r.settings.template = Some("{{ messages }}".into());
    let a = args(&r);
    assert_eq!(template_source(&r).label(), "override");
    assert_eq!(
        pair(&a, "--chat-template").as_deref(),
        Some("{{ messages }}")
    );

    // File override.
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("t.jinja");
    std::fs::write(&f, "{{ x }}").unwrap();
    r.settings.template = Some(f.display().to_string());
    let a = args(&r);
    assert_eq!(
        pair(&a, "--chat-template-file").as_deref(),
        Some(f.to_str().unwrap())
    );
    assert!(pair(&a, "--chat-template").is_none());

    // A missing file is a configuration error, not a silent fallback.
    r.settings.template = Some("/nonexistent/t.jinja".into());
    assert!(matches!(
        LlamaCppEngine::model_args(&r),
        Err(EngineError::InvalidEngineSetting { .. })
    ));
}

#[test]
fn prepare_appends_extra_args_last_and_uses_health() {
    let mut r = chat();
    r.settings.extra_args = Some(vec!["--threads".into(), "3".into()]);
    for engine in [LlamaCppEngine::mainline(), LlamaCppEngine::prism()] {
        let spec = engine
            .prepare(&r, &install(&["--cache-reuse", "256"]))
            .unwrap();
        let a = spec.args_lossy();
        assert_eq!(&a[..4], ["--host", "127.0.0.1", "--port", "5000"]);
        let tail: Vec<_> = a[a.len() - 4..].to_vec();
        assert_eq!(tail, ["--cache-reuse", "256", "--threads", "3"]);
        assert_eq!(spec.health.path, "/health");
        assert!(spec.health.ready.matches(200, ""));
        assert!(!spec.health.ready.matches(503, ""));
        assert_eq!(spec.engine, engine.id());
    }
}

#[test]
fn safetensors_are_refused() {
    let r = LaunchRequest::new("m", "/m", ModelFormat::Safetensors, ModelKind::Chat);
    assert!(matches!(
        LlamaCppEngine::mainline().prepare(&r, &install(&[])),
        Err(EngineError::UnsupportedFormat { .. })
    ));
}

/// Real `llama-server` end to end. Needs `ALKAHEST_TEST_ENGINE=1`, an installed llama.cpp
/// (`alkahest engines install llama-cpp`, or `ALKAHEST_TEST_LLAMA_SERVER=<binary>`) and a
/// tiny GGUF: `ALKAHEST_TEST_GGUF=<file>`, else `hf.co/ggml-org/tiny-llamas:Q4_0` from the
/// local catalog (`alkahest pull hf.co/ggml-org/tiny-llamas:Q4_0`).
#[tokio::test(flavor = "multi_thread")]
async fn real_llama_server_serves_and_stops() {
    if std::env::var("ALKAHEST_TEST_ENGINE").as_deref() != Ok("1") {
        eprintln!("skipped: set ALKAHEST_TEST_ENGINE=1");
        return;
    }
    use alkahest_core::config::{LoadOptions, load};
    use alkahest_engine::{
        EngineRegistry, EngineState, FsLocator, LocateQuery, SpawnOptions, launch,
    };
    use std::sync::Arc;
    use std::time::Duration;

    let loaded = load(&LoadOptions::default()).unwrap();
    let paths = loaded.config.resolve_paths(&loaded.paths);
    let model_path: PathBuf = match std::env::var_os("ALKAHEST_TEST_GGUF") {
        Some(p) => p.into(),
        None => {
            let catalog = alkahest_store::Catalog::open(&paths).unwrap();
            let entry = catalog
                .resolve_loadable("hf.co/ggml-org/tiny-llamas:Q4_0")
                .expect("pull hf.co/ggml-org/tiny-llamas:Q4_0 first or set ALKAHEST_TEST_GGUF");
            entry.entry.model_path().unwrap().to_path_buf()
        }
    };

    let locator = FsLocator::from_config(&loaded.config, &paths);
    let registry = EngineRegistry::with_builtin_engines(Arc::new(locator));
    let mut install = registry
        .locate(
            EngineId::LlamaCpp,
            &LocateQuery::for_accelerator(Accelerator::Cpu),
        )
        .expect("install llama.cpp: alkahest engines install llama-cpp");
    if let Some(bin) = std::env::var_os("ALKAHEST_TEST_LLAMA_SERVER") {
        install.binary = bin.into();
    }

    let mut req = LaunchRequest::new("tiny", model_path, ModelFormat::Gguf, ModelKind::Completion);
    req.settings.context_length = Some(512);
    req.num_parallel = Some(1);
    let engine = LlamaCppEngine::mainline();
    let handle = launch(
        |port| engine.prepare(&req.clone().with_port(port), &install),
        &SpawnOptions {
            model: "tiny".into(),
            ..SpawnOptions::default()
        },
    )
    .await
    .expect("llama-server starts and becomes healthy");
    assert_eq!(handle.state(), EngineState::Ready);

    let base = handle.base_url();
    let client = reqwest::Client::new();
    let models: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<String> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert!(ids.contains(&"tiny".to_string()), "{ids:?}");

    let done: serde_json::Value = client
        .post(format!("{base}/completion"))
        .json(&serde_json::json!({"prompt": "Once upon a time", "n_predict": 8, "temperature": 0}))
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !done["content"].as_str().unwrap_or_default().is_empty(),
        "{done}"
    );

    let metrics = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics.contains("llamacpp:"), "--metrics is on");
    let slots = client.get(format!("{base}/slots")).send().await.unwrap();
    assert!(slots.status().is_success(), "--slots is on");

    let exit = handle.stop().await;
    assert!(exit.requested && !exit.crashed(), "{exit}");
}

/// Embedding mode against the real binary: `ALKAHEST_TEST_ENGINE=1` plus
/// `ALKAHEST_TEST_EMBED_GGUF=<file>` (for example an `all-minilm` or `nomic-embed-text` GGUF).
#[tokio::test(flavor = "multi_thread")]
async fn real_llama_server_embeddings() {
    use alkahest_core::config::{LoadOptions, load};
    use alkahest_engine::{EngineRegistry, FsLocator, LocateQuery, SpawnOptions, launch};
    use std::sync::Arc;

    let (Ok("1"), Some(model)) = (
        std::env::var("ALKAHEST_TEST_ENGINE").as_deref(),
        std::env::var_os("ALKAHEST_TEST_EMBED_GGUF"),
    ) else {
        eprintln!("skipped: set ALKAHEST_TEST_ENGINE=1 and ALKAHEST_TEST_EMBED_GGUF");
        return;
    };
    let loaded = load(&LoadOptions::default()).unwrap();
    let paths = loaded.config.resolve_paths(&loaded.paths);
    let registry = EngineRegistry::with_builtin_engines(Arc::new(FsLocator::from_config(
        &loaded.config,
        &paths,
    )));
    let install = registry
        .locate(
            EngineId::LlamaCpp,
            &LocateQuery::for_accelerator(Accelerator::Cpu),
        )
        .expect("install llama.cpp first");
    let req = LaunchRequest::new("emb", model, ModelFormat::Gguf, ModelKind::Embeddings);
    let engine = LlamaCppEngine::mainline();
    let handle = launch(
        |port| engine.prepare(&req.clone().with_port(port), &install),
        &SpawnOptions {
            model: "emb".into(),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let v: serde_json::Value = reqwest::Client::new()
        .post(format!("{}/v1/embeddings", handle.base_url()))
        .json(&serde_json::json!({"model": "emb", "input": "hello"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        v["data"][0]["embedding"].as_array().unwrap().len() > 8,
        "{v}"
    );
    handle.stop().await;
}

fn spec_args(req: &LaunchRequest, inst: &EngineInstall) -> Vec<String> {
    LlamaCppEngine::mainline()
        .prepare(req, inst)
        .unwrap()
        .args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect()
}

/// Found in the vision tests: a CUDA machine with only the CPU build installed got `-ngl 999`.
#[test]
fn cpu_only_build_never_offloads() {
    let mut gpu = chat();
    gpu.accelerator = Accelerator::Cuda {
        major: 12,
        minor: 4,
    };
    gpu.settings.gpu_layers = Some(-1);
    let cpu_build = install(&[]);
    let a = spec_args(&gpu, &cpu_build);
    assert!(pair(&a, "-ngl").is_none(), "{a:?}");
    assert!(pair(&a, "--fit").is_none(), "{a:?}");

    // The CUDA build passes the pre-launch runtime check only where the CUDA runtime is
    // found, so give it stand-in libraries instead of depending on the host's toolkit.
    let runtime = tempfile::tempdir().unwrap();
    let os = alkahest_recipes::Host::current().os;
    for alternatives in alkahest_recipes::cuda_runtime_libraries(&os, 12) {
        std::fs::write(runtime.path().join(&alternatives[0]), b"").unwrap();
    }
    let mut cuda_build = install(&[]);
    cuda_build.variant = Some("cuda12.4".into());
    cuda_build.library_dirs = vec![runtime.path().to_path_buf()];
    assert_eq!(
        pair(&spec_args(&gpu, &cuda_build), "-ngl").as_deref(),
        Some("999")
    );

    // macOS archives labelled `cpu` carry Metal.
    let mut metal = chat();
    metal.accelerator = Accelerator::Metal;
    assert_eq!(
        pair(&spec_args(&metal, &cpu_build), "--fit").as_deref(),
        Some("on")
    );
}

#[test]
fn runs_on_follows_the_build_variant() {
    let cuda = Accelerator::Cuda {
        major: 12,
        minor: 4,
    };
    let mut i = install(&[]);
    assert_eq!(i.runs_on(cuda), Accelerator::Cpu);
    assert_eq!(i.runs_on(Accelerator::Vulkan), Accelerator::Cpu);
    assert_eq!(i.runs_on(Accelerator::Metal), Accelerator::Metal);
    i.variant = Some("cuda12.4".into());
    assert_eq!(i.runs_on(cuda), cuda);
    i.variant = None;
    assert_eq!(i.runs_on(cuda), cuda);
}

/// Bytes of a tiny GGUF header: `general.architecture = arch`, plus
/// `dflash.has_markov_context = true` when `markov` (no tensors).
fn drafter_gguf(arch: &str, markov: bool) -> Vec<u8> {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut o = b"GGUF".to_vec();
    o.extend(3u32.to_le_bytes());
    o.extend(0u64.to_le_bytes());
    o.extend((1 + u64::from(markov)).to_le_bytes());
    s(&mut o, "general.architecture");
    o.extend(8u32.to_le_bytes());
    s(&mut o, arch);
    if markov {
        s(&mut o, "dflash.has_markov_context");
        o.extend(7u32.to_le_bytes());
        o.push(1);
    }
    while !o.len().is_multiple_of(32) {
        o.push(0);
    }
    o
}

#[test]
fn adapters_are_passed_at_their_scale() {
    let mut r = chat();
    r.adapters = vec!["/m/a.gguf".into(), "/m/b.gguf".into()];
    let a = args(&r);
    let loras: Vec<&String> = a
        .iter()
        .enumerate()
        .filter(|(i, _)| *i > 0 && a[i - 1] == "--lora")
        .map(|(_, v)| v)
        .collect();
    assert_eq!(loras, ["/m/a.gguf", "/m/b.gguf"]);

    r.settings.lora_scale = Some(0.5);
    let a = args(&r);
    assert_eq!(pair(&a, "--lora-scaled").as_deref(), Some("/m/a.gguf:0.5"));
    assert!(!a.iter().any(|x| x == "--lora"));

    r.settings.lora_scale = Some(0.0);
    let a = args(&r);
    assert!(!a.iter().any(|x| x.starts_with("--lora")), "{a:?}");
}

#[test]
fn moe_cache_keeps_experts_on_the_host_with_a_gpu_cache() {
    let mut r = chat();
    r.settings.moe_cache = Some("8192".into());
    r.settings.moe_cache_cpu_share = Some(0.25);
    // CPU: no cache to fill, nothing passed.
    let a = args(&r);
    assert!(
        !a.iter()
            .any(|x| x.starts_with("--moe-cache") || x == "--cpu-moe"),
        "{a:?}"
    );

    r.accelerator = Accelerator::Cuda {
        major: 12,
        minor: 8,
    };
    let a = args(&r);
    assert!(a.iter().any(|x| x == "--cpu-moe"), "{a:?}");
    assert_eq!(pair(&a, "--moe-cache-mib").as_deref(), Some("8192"));
    assert_eq!(pair(&a, "--moe-cache-cpu-share").as_deref(), Some("0.25"));

    r.settings.moe_cache = Some("auto".into());
    r.settings.moe_cache_cpu_share = None;
    let a = args(&r);
    assert_eq!(pair(&a, "--moe-cache-mib").as_deref(), Some("auto"));
    assert!(pair(&a, "--moe-cache-cpu-share").is_none());
}

#[test]
fn drafter_type_follows_the_gguf_header() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, bytes: Vec<u8>| {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let dspark = write("dspark.gguf", drafter_gguf("dflash", true));
    let dflash = write("dflash.gguf", drafter_gguf("dflash", false));
    let dflash2 = write("dflash2.gguf", drafter_gguf("dflash2", false));
    let small = write("small.gguf", drafter_gguf("qwen3", false));
    assert_eq!(
        alkahest_engine::spec_type_for_drafter(&dspark),
        "draft-dspark"
    );
    assert_eq!(
        alkahest_engine::spec_type_for_drafter(&dflash),
        "draft-dflash"
    );
    assert_eq!(
        alkahest_engine::spec_type_for_drafter(&dflash2),
        "draft-dflash2"
    );
    assert_eq!(
        alkahest_engine::spec_type_for_drafter(&small),
        "draft-simple"
    );
    assert_eq!(
        alkahest_engine::spec_type_for_drafter(&dir.path().join("missing.gguf")),
        "draft-simple"
    );

    let mut r = chat();
    r.draft_path = Some(dspark.clone());
    let a = args(&r);
    assert_eq!(pair(&a, "-md"), Some(dspark.display().to_string()));
    assert_eq!(pair(&a, "--spec-type").as_deref(), Some("draft-dspark"));
    assert!(!a.iter().any(|x| x == "-ngld"), "CPU run: {a:?}");
    assert!(!a.iter().any(|x| x == "--spec-draft-n-max"));

    r.accelerator = Accelerator::Cuda {
        major: 12,
        minor: 8,
    };
    r.settings.draft_max = Some(5);
    let a = args(&r);
    assert_eq!(pair(&a, "-ngld").as_deref(), Some("999"));
    assert_eq!(pair(&a, "--spec-draft-n-max").as_deref(), Some("5"));

    r.settings.draft = Some(false);
    let a = args(&r);
    assert!(!a.iter().any(|x| x == "-md" || x == "--spec-type"), "{a:?}");
}

/// Bytes of a tiny GGUF header of a model with `nextn` embedded multi-token-prediction heads
/// (`<arch>.nextn_predict_layers`), and the head tensor of the last block when `head_tensor`.
fn mtp_gguf(arch: &str, nextn: u32, head_tensor: bool) -> Vec<u8> {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut o = b"GGUF".to_vec();
    o.extend(3u32.to_le_bytes());
    o.extend(u64::from(head_tensor).to_le_bytes());
    o.extend(3u64.to_le_bytes());
    s(&mut o, "general.architecture");
    o.extend(8u32.to_le_bytes());
    s(&mut o, arch);
    for (k, v) in [("block_count", 2u32), ("nextn_predict_layers", nextn)] {
        s(&mut o, &format!("{arch}.{k}"));
        o.extend(4u32.to_le_bytes());
        o.extend(v.to_le_bytes());
    }
    if head_tensor {
        s(&mut o, "blk.1.nextn.eh_proj.weight");
        o.extend(2u32.to_le_bytes());
        o.extend(4u64.to_le_bytes());
        o.extend(4u64.to_le_bytes());
        o.extend(0u32.to_le_bytes());
        o.extend(0u64.to_le_bytes());
    }
    while !o.len().is_multiple_of(32) {
        o.push(0);
    }
    o
}

/// Qwen4 GGUFs embed their MTP head: `draft = true` drafts with it (`--spec-type draft-mtp`,
/// no `-md`); unset or `false` leaves speculation off. An `mtp-*.gguf` sidecar given as the
/// drafter file is typed `draft-mtp` from its head tensor.
#[test]
fn embedded_mtp_heads_draft_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir
        .path()
        .join("Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf");
    std::fs::write(&model, mtp_gguf("qwen4exp", 1, true)).unwrap();
    assert_eq!(alkahest_engine::embedded_mtp_layers(&model), 1);

    let mut r = chat();
    r.model_path = model.clone();
    let a = args(&r);
    assert!(!a.iter().any(|x| x == "--spec-type"), "unset: {a:?}");

    r.settings.draft = Some(true);
    r.settings.draft_max = Some(2);
    let a = args(&r);
    assert_eq!(pair(&a, "--spec-type").as_deref(), Some("draft-mtp"));
    assert_eq!(pair(&a, "--spec-draft-n-max").as_deref(), Some("2"));
    assert!(!a.iter().any(|x| x == "-md" || x == "-ngld"), "{a:?}");

    r.settings.draft = Some(false);
    assert!(!args(&r).iter().any(|x| x == "--spec-type"));

    // A model without MTP heads ignores draft = true when it has no drafter file.
    let plain = dir.path().join("plain.gguf");
    std::fs::write(&plain, mtp_gguf("llama", 0, false)).unwrap();
    r.model_path = plain;
    r.settings.draft = Some(true);
    assert!(!args(&r).iter().any(|x| x == "--spec-type"));

    let sidecar = dir.path().join("mtp-Qwen4-35B-A3B-Q8_0.gguf");
    std::fs::write(&sidecar, mtp_gguf("qwen4exp", 1, true)).unwrap();
    assert_eq!(
        alkahest_engine::spec_type_for_drafter(&sidecar),
        "draft-mtp"
    );
    r.draft_path = Some(sidecar.clone());
    let a = args(&r);
    assert_eq!(pair(&a, "-md"), Some(sidecar.display().to_string()));
    assert_eq!(pair(&a, "--spec-type").as_deref(), Some("draft-mtp"));
}

/// `reasoning_effort` becomes `--reasoning-effort <level>` after the template kwargs, and
/// `off` becomes `--reasoning off`; unset passes neither.
#[test]
fn reasoning_effort_sets_the_template_default() {
    let mut r = chat();
    let a = args(&r);
    assert!(
        !a.iter()
            .any(|x| x == "--reasoning-effort" || x == "--reasoning")
    );
    r.settings
        .chat_template_kwargs
        .insert("reasoning_effort".into(), serde_json::json!("low"));
    r.settings.reasoning_effort = Some("xhigh".into());
    let a = args(&r);
    assert_eq!(pair(&a, "--reasoning-effort").as_deref(), Some("xhigh"));
    let kw = a
        .iter()
        .position(|x| x == "--chat-template-kwargs")
        .unwrap();
    let eff = a.iter().position(|x| x == "--reasoning-effort").unwrap();
    assert!(kw < eff, "{a:?}");
    r.settings.reasoning_effort = Some("off".into());
    let a = args(&r);
    assert_eq!(pair(&a, "--reasoning").as_deref(), Some("off"));
    assert!(!a.iter().any(|x| x == "--reasoning-effort"));
}
