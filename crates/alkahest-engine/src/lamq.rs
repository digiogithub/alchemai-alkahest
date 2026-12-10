//! LookAtMyQuant `lamq serve` adapter (ALK-US-0164).
//!
//! `lamq` is the Python runtime (MIT) of LookAtMyQuant packs: trellis-quantised folders
//! (`manifest.json` format `qwen4-packed-1`, `qwen4-packed-1-split`) that no other engine loads.
//! Its server speaks OpenAI `/v1/chat/completions` (thinking in `reasoning_content`) and
//! Anthropic `/v1/messages`, and answers `GET /health` once its warm-up is done. It binds the
//! port before the warm-up and only accepts requests after it, so probes time out (rather
//! than fail) for the first minute; the supervisor's probe timeout covers that.
//!
//! The pack's companions live inside the snapshot (`mtp/`, `ple/`, see
//! `alkahest_hf::lamq`), so the child runs with the Hugging Face libraries offline and never
//! downloads anything itself.
//!
//! Settings: `context_length` -> `--context`; `draft` -> `--drafter <snapshot>/mtp` (unset or
//! `true` when the snapshot has one) or `--no-mtp` (`false`); `draft_max` ->
//! `--draft-block-size`; `reasoning_effort`; `temperature` / `top_p` / `top_k` / `seed` /
//! `max_tokens` as the server defaults a request does not override; `kv_cache_type_k` ->
//! `--global-kv` (`bf16`, `q8_0`, `q4_0`, `host_q8`). Anything else (`--router-mode fast` on
//! split packs) goes through `extra_args`.

use std::time::Duration;

use alkahest_gguf::ModelFormat;
use alkahest_sysinfo::Accelerator;

use crate::capability::{Capabilities, Capability as C};
use crate::engine::Engine;
use crate::error::{EngineError, Result};
use crate::id::{ApiDialect, EngineId};
use crate::launch::{HealthCheck, LaunchRequest, LaunchSpec};
use crate::locator::EngineInstall;

/// Load plus warm-up: 52 s for the 11.4 GB Qwen4 pack on an RTX 4000 Ada (2026-12-10), more on
/// a cold page cache or when Triton compiles its kernels for a new GPU.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(900);

/// Time between SIGTERM and SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(30);

/// Snapshot directory holding the MTP drafter companion (`alkahest_hf::lamq::MTP_PREFIX`).
pub const MTP_DIR: &str = "mtp";

/// Snapshot directory holding an n-gram table companion (`alkahest_hf::lamq::PLE_PREFIX`).
pub const PLE_DIR: &str = "ple";

/// `--global-kv` values the Qwen4 runtime accepts (besides `auto`, its default).
pub const GLOBAL_KV: [&str; 4] = ["bf16", "q8_0", "q4_0", "host_q8"];

/// The `lamq` engine.
#[derive(Debug, Default, Clone, Copy)]
pub struct LamqEngine;

impl LamqEngine {
    /// The `--device` value for an accelerator: `cuda` on NVIDIA, `mlx` on Apple Silicon.
    pub fn device(accelerator: Accelerator) -> Result<&'static str> {
        match accelerator {
            Accelerator::Cuda { .. } => Ok("cuda"),
            Accelerator::Metal => Ok("mlx"),
            _ => Err(EngineError::UnsupportedPlatform {
                engine: EngineId::Lamq,
                reason: "LookAtMyQuant packs need an NVIDIA GPU (CUDA) or Apple Silicon (MLX)"
                    .into(),
            }),
        }
    }

    /// Arguments after `serve <dir>` that follow from the model and its settings.
    pub fn model_args(req: &LaunchRequest) -> Result<Vec<String>> {
        let s = &req.settings;
        let mut a: Vec<String> = vec![
            "--device".into(),
            Self::device(req.accelerator)?.into(),
            "--model-id".into(),
            req.model.clone(),
        ];
        if let Some(ctx) = s.context_length.filter(|c| *c > 0) {
            a.extend(["--context".into(), ctx.to_string()]);
        }
        let mtp = req.model_path.join(MTP_DIR);
        match s.draft {
            Some(false) => a.push("--no-mtp".into()),
            Some(true) if !mtp.is_dir() => {
                return Err(EngineError::InvalidEngineSetting {
                    value: "draft=true".into(),
                    reason: format!(
                        "`{}` has no MTP drafter (`{MTP_DIR}/`); pull it again or unset `draft`",
                        req.model
                    ),
                });
            }
            _ if mtp.is_dir() => {
                a.extend(["--drafter".into(), mtp.to_string_lossy().into_owned()]);
            }
            _ => {}
        }
        if let Some(n) = s.draft_max.filter(|n| *n > 0)
            && s.draft != Some(false)
        {
            a.extend(["--draft-block-size".into(), n.to_string()]);
        }
        let ple = req.model_path.join(PLE_DIR);
        if ple.is_dir() {
            a.extend(["--ple-table".into(), ple.to_string_lossy().into_owned()]);
        }
        if let Some(e) = &s.reasoning_effort {
            a.extend(["--reasoning-effort".into(), e.clone()]);
        }
        if let Some(t) = s.temperature {
            a.extend(["--temp".into(), t.to_string()]);
        }
        if let Some(p) = s.top_p {
            a.extend(["--top-p".into(), p.to_string()]);
        }
        if let Some(k) = s.top_k {
            a.extend(["--top-k".into(), k.to_string()]);
        }
        if let Some(seed) = s.seed {
            a.extend(["--seed".into(), seed.to_string()]);
        }
        if let Some(n) = s.max_tokens.filter(|n| *n > 0) {
            a.extend(["--max-tokens".into(), n.to_string()]);
        }
        if let Some(kv) = &s.kv_cache_type_k {
            let kv = kv.to_ascii_lowercase();
            if !GLOBAL_KV.contains(&kv.as_str()) {
                return Err(EngineError::InvalidEngineSetting {
                    value: format!("kv_cache_type_k={kv}"),
                    reason: format!("the lamq engine accepts {}", GLOBAL_KV.join(", ")),
                });
            }
            a.extend(["--global-kv".into(), kv]);
        }
        Ok(a)
    }
}

impl Engine for LamqEngine {
    fn id(&self) -> EngineId {
        EngineId::Lamq
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::of(&[C::Chat])
    }

    fn formats(&self) -> &'static [ModelFormat] {
        &[ModelFormat::Lamq]
    }

    fn dialect(&self) -> ApiDialect {
        ApiDialect::LamqOpenAi
    }

    fn prepare(&self, req: &LaunchRequest, install: &EngineInstall) -> Result<LaunchSpec> {
        self.check(req)?;
        let mut spec = LaunchSpec::new(
            EngineId::Lamq,
            &install.binary,
            req.host,
            req.port,
            ApiDialect::LamqOpenAi,
        );
        spec.working_dir = install.root.clone();
        spec.prepend_library_dirs(&install.library_dirs);
        spec.arg("serve")
            .arg(&req.model_path)
            .flag("--host", req.host.to_string())
            .flag("--port", req.port.to_string());
        for a in Self::model_args(req)? {
            spec.arg(a);
        }
        for (k, v) in [
            ("HF_HUB_OFFLINE", "1"),
            ("TRANSFORMERS_OFFLINE", "1"),
            ("HF_HUB_DISABLE_TELEMETRY", "1"),
            ("DO_NOT_TRACK", "1"),
        ] {
            spec.env.insert(k.to_string(), v.into());
        }
        spec.health = HealthCheck::health_2xx();
        spec.startup_timeout = STARTUP_TIMEOUT;
        spec.stop_grace = STOP_GRACE;
        for a in &install.extra_args {
            spec.arg(a);
        }
        for a in req.settings.extra_args.iter().flatten() {
            spec.arg(a);
        }
        Ok(spec)
    }
}
