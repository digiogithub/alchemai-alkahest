//! Catalog administration (ALK-SP-0005.R6, ALK-SP-0008.R3/R5, ALK-US-0097).
//!
//! Model names travel as one percent-encoded path segment (`hf.co%2Forg%2Frepo%3AQ4_K_M`),
//! because they contain `/` and `:`.
//!
//! * `GET /alkahest/v1/models`: the merged catalog (every `ModelSummary` field plus the
//!   runtime state of loaded models) and the store paths and counts.
//! * `GET /alkahest/v1/models/{name}`: summary, template, system prompt, licence,
//!   `default_parameters` (the params layer; `parameters` stays the parameter-count label).
//! * `DELETE /alkahest/v1/models/{name}`: unloads, then deletes (Ollama-store models: 403).
//! * `POST /alkahest/v1/copy` `{"source": .., "destination": ..}`.
//! * `GET|PUT|DELETE /alkahest/v1/models/{name}/settings`: the per-model overlay; `GET` adds
//!   the recommended layer, the effective values and the layer that decided each one.
//! * `GET /alkahest/v1/models/{name}/recommended`: the stored recommended defaults.
//! * `GET /alkahest/v1/models/{name}/estimate?context_length=&num_parallel=&kv_cache_type_k=&kv_cache_type_v=&flash_attention=&gpu_layers=`:
//!   memory estimate for the effective settings with these overrides (GGUF models).

use std::str::FromStr;

use alkahest_engine::LaunchRequest;
use alkahest_gguf::{Gguf, ModelFormat};
use alkahest_sched::{
    DEFAULT_CONTEXT_LENGTH, EstimateConfig, GpuLayers, KvCacheType, ModelProfile, ModelStatus,
    SchedError, Scheduler, estimate,
};
use alkahest_store::{
    Catalog, CatalogEntry, MAX_NUM_PARALLEL, ModelName, ModelRef, ModelSettings, Origin, ScopedRef,
    StoreError,
};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::context::admin;
use super::{parse_body, reply};
use crate::service::{self, HttpError, blocking};
use crate::state::AppState;

fn not_found(e: StoreError, model: &str) -> HttpError {
    match e {
        StoreError::ModelNotFound { .. } => HttpError::model_not_found(model),
        other => HttpError::from_store(&other),
    }
}

/// A short name without the default `:latest` tag (`llama3.2` loads as `llama3.2:latest`).
fn bare(name: &str) -> &str {
    name.strip_suffix(":latest").unwrap_or(name)
}

/// The runtime fields of a loaded model, matched by display name or digest.
fn runtime_of(entry: &CatalogEntry, loaded: &[ModelStatus]) -> Value {
    let name = entry.entry.name.display_short();
    let digest = entry.entry.manifest_digest.to_string();
    loaded
        .iter()
        .find(|m| m.digest == digest || bare(&m.name) == bare(&name))
        .map_or(Value::Null, |m| {
            json!({
                "state": m.state,
                "processor": m.processor_label,
                "engine": m.engine.to_string(),
                "context_length": m.context_length,
                "ram_bytes": m.ram_bytes,
                "vram_bytes": m.vram_bytes,
                "active_requests": m.active_requests,
                "queued_requests": m.queued_requests,
                "expires_in_ms": m.expires_in_ms,
            })
        })
}

fn row(entry: &CatalogEntry, loaded: &[ModelStatus]) -> Value {
    let mut v = serde_json::to_value(entry.summary()).unwrap_or(Value::Null);
    v["runtime"] = runtime_of(entry, loaded);
    v
}

async fn loaded(state: &AppState) -> Vec<ModelStatus> {
    match state.service::<Scheduler>() {
        Some(s) => s.snapshot().models,
        None => Vec::new(),
    }
}

/// `GET /alkahest/v1/models`.
pub(super) async fn list(State(state): State<AppState>) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        let loaded = loaded(&state).await;
        let doc = blocking(move || {
            let entries = catalog.list().map_err(|e| HttpError::from_store(&e))?;
            let models: Vec<Value> = entries.iter().map(|e| row(e, &loaded)).collect();
            let count = |label: &str| {
                entries
                    .iter()
                    .filter(|e| e.source_label() == label)
                    .fold((0usize, 0u64), |(n, b), e| (n + 1, b + e.entry.size))
            };
            let (alk_n, alk_b) = count("alkahest");
            let ollama_count = catalog
                .ollama()
                .and_then(|_| catalog.list_origin(Origin::Ollama).ok())
                .map(|v| v.len());
            Ok(json!({
                "models": models,
                "stores": {
                    "alkahest": {
                        "path": catalog.alkahest().root(),
                        "models": alk_n,
                        "size": alk_b,
                    },
                    "ollama": catalog.ollama().map(|o| json!({
                        "path": o.root(),
                        "models": ollama_count,
                        "read_only": true,
                    })),
                },
                "warnings": catalog.warnings(),
            }))
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}

/// `GET /alkahest/v1/models/{name}`.
pub(super) async fn detail(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        let loaded = loaded(&state).await;
        let doc = blocking(move || {
            let entry = catalog.resolve(&name).map_err(|e| not_found(e, &name))?;
            let d = catalog
                .detail(&entry)
                .map_err(|e| HttpError::from_store(&e))?;
            let mut v = row(&entry, &loaded);
            v["template"] = json!(d.template);
            v["template_from_gguf"] = json!(d.template_from_gguf);
            v["system"] = json!(d.system);
            v["license"] = json!(d.license);
            // `parameters` stays the parameter-count label of the row; the params layer's
            // default map gets its own key so both keep one JSON type (ALK-US-0103).
            v["default_parameters"] = json!(d.parameters);
            v["source_info"] = json!(d.source);
            v["shadows"] = json!(entry.shadows.iter().map(|o| o.as_str()).collect::<Vec<_>>());
            v["not_loadable_reason"] = json!(entry.not_loadable_reason());
            // Companion layers the desktop offers switches for (ALK-US-0153).
            v["adapters"] = json!(entry.entry.adapter_paths().len());
            v["drafter"] = json!(entry.entry.draft_path().is_some());
            // MTP heads inside the weights (Qwen4): `draft = true` drafts with them.
            v["drafter_embedded"] = json!(
                entry
                    .entry
                    .weights_path()
                    .is_some_and(|p| alkahest_engine::embedded_mtp_layers(&p) > 0)
            );
            Ok(v)
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}

/// `DELETE /alkahest/v1/models/{name}`.
pub(super) async fn delete(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        if let Some(s) = state.service::<Scheduler>() {
            match s.unload(&name).await {
                Ok(()) | Err(SchedError::NotLoaded { .. }) => {}
                Err(e) => tracing::warn!(model = %name, error = %e, "unload before delete"),
            }
        }
        let n = name.clone();
        let report = blocking(move || catalog.remove(&n).map_err(|e| not_found(e, &n))).await?;
        Ok(Json(json!({
            "deleted": name,
            "blobs_removed": report.blobs_removed,
            "blobs_kept": report.blobs_kept,
            "reclaimed": report.reclaimed,
        }))
        .into_response())
    }
    .await;
    reply(&state, r)
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyRequest {
    source: String,
    destination: String,
}

/// `POST /alkahest/v1/copy`.
pub(super) async fn copy(State(state): State<AppState>, body: Bytes) -> Response {
    let r = async {
        let req: CopyRequest = parse_body(&body)?;
        if req.source.trim().is_empty() || req.destination.trim().is_empty() {
            return Err(HttpError::bad_request(
                "source and destination are required",
            ));
        }
        let catalog = service::catalog(&state)?;
        let (name, report) = blocking(move || {
            catalog
                .copy(&req.source, &req.destination)
                .map_err(|e| not_found(e, &req.source))
        })
        .await?;
        Ok(Json(json!({
            "name": name.display_short(),
            "blobs_copied": report.blobs_copied,
            "bytes_copied": report.bytes_copied,
        }))
        .into_response())
    }
    .await;
    reply(&state, r)
}

/// The store name to configure: the installed model's, else the parsed reference (a model may
/// be configured before it is pulled, as `alkahest config model` allows).
fn target_name(
    catalog: &Catalog,
    input: &str,
) -> Result<(ModelName, Option<CatalogEntry>), HttpError> {
    match catalog.resolve(input) {
        Ok(e) => Ok((e.entry.name.clone(), Some(e))),
        Err(StoreError::ModelNotFound { .. }) => {
            let scoped = ScopedRef::from_str(input).map_err(|e| {
                HttpError::bad_request(format!("invalid model name `{input}`: {e}"))
            })?;
            match scoped.reference {
                ModelRef::Digest(_) => Err(HttpError::model_not_found(input)),
                r => r
                    .store_name()
                    .map_err(|e| HttpError::bad_request(e.to_string()))?
                    .map(|n| (n, None))
                    .ok_or_else(|| HttpError::model_not_found(input)),
            }
        }
        Err(e) => Err(HttpError::from_store(&e)),
    }
}

fn settings_doc(
    catalog: &Catalog,
    global: &ModelSettings,
    name: &ModelName,
    entry: Option<&CatalogEntry>,
) -> Result<Value, HttpError> {
    let overlays = catalog
        .overlays()
        .ok_or_else(|| HttpError::internal("this catalog has no overlay store"))?;
    let st = |e: StoreError| HttpError::from_store(&e);
    let overlay = overlays.get(name).map_err(st)?;
    let recommended = overlays.recommended(name).map_err(st)?;
    let eff = match entry {
        Some(e) => catalog
            .effective_settings(e, &ModelSettings::default(), global, None)
            .map_err(st)?,
        None => overlays
            .resolve(
                name,
                &ModelSettings::default(),
                global,
                None,
                &ModelSettings::default(),
            )
            .map_err(st)?,
    };
    let origins: Map<String, Value> = eff
        .origins
        .iter()
        .map(|(k, v)| (k.clone(), json!(v.as_str())))
        .collect();
    Ok(json!({
        "model": name.display_short(),
        "installed": entry.is_some(),
        "path": overlays.model_path(name),
        "overlay": overlay,
        "recommended": recommended,
        "effective": eff.settings,
        "origins": origins,
    }))
}

fn global_defaults(state: &AppState) -> ModelSettings {
    admin(state)
        .map(|c| ModelSettings::global_defaults(&c.config))
        .unwrap_or_default()
}

/// `GET /alkahest/v1/models/{name}/settings`.
pub(super) async fn get_settings(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        let global = global_defaults(&state);
        let doc = blocking(move || {
            let (n, entry) = target_name(&catalog, &name)?;
            settings_doc(&catalog, &global, &n, entry.as_ref())
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}

/// `PUT /alkahest/v1/models/{name}/settings`: replaces the overlay with the body (a
/// `ModelSettings` object; unknown keys are refused). Takes effect on the next load.
pub(super) async fn put_settings(
    State(state): State<AppState>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let r = async {
        let settings: ModelSettings = parse_body(&body)?;
        validate(&settings)?;
        let catalog = service::catalog(&state)?;
        let global = global_defaults(&state);
        let doc = blocking(move || {
            let (n, entry) = target_name(&catalog, &name)?;
            let overlays = catalog
                .overlays()
                .ok_or_else(|| HttpError::internal("this catalog has no overlay store"))?;
            overlays
                .put(&n, &settings)
                .map_err(|e| HttpError::from_store(&e))?;
            settings_doc(&catalog, &global, &n, entry.as_ref())
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}

/// `DELETE /alkahest/v1/models/{name}/settings`: removes the overlay.
pub(super) async fn delete_settings(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        let global = global_defaults(&state);
        let doc = blocking(move || {
            let (n, entry) = target_name(&catalog, &name)?;
            let overlays = catalog
                .overlays()
                .ok_or_else(|| HttpError::internal("this catalog has no overlay store"))?;
            overlays
                .put(&n, &ModelSettings::default())
                .map_err(|e| HttpError::from_store(&e))?;
            settings_doc(&catalog, &global, &n, entry.as_ref())
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}

/// Value checks the type system does not make: values an engine would refuse at load time
/// are better refused when the user saves them.
fn validate(s: &ModelSettings) -> Result<(), HttpError> {
    let range = |name: &str, v: Option<f64>, lo: f64, hi: f64| match v {
        Some(x) if !(lo..=hi).contains(&x) => Err(HttpError::bad_request(format!(
            "{name} must be between {lo} and {hi}"
        ))),
        _ => Ok(()),
    };
    range("temperature", s.temperature, 0.0, 5.0)?;
    range("top_p", s.top_p, 0.0, 1.0)?;
    range("min_p", s.min_p, 0.0, 1.0)?;
    if s.context_length == Some(0) {
        return Err(HttpError::bad_request("context_length must be at least 1"));
    }
    if let Some(n) = s.num_parallel
        && !(1..=MAX_NUM_PARALLEL).contains(&n)
    {
        return Err(HttpError::bad_request(format!(
            "num_parallel must be between 1 and {MAX_NUM_PARALLEL}"
        )));
    }
    for (name, v) in [
        ("kv_cache_type_k", &s.kv_cache_type_k),
        ("kv_cache_type_v", &s.kv_cache_type_v),
    ] {
        if let Some(t) = v
            && KvCacheType::parse(t).is_none()
        {
            return Err(HttpError::bad_request(format!(
                "{name}: unknown cache type `{t}`"
            )));
        }
    }
    // Per-model engine arguments may not take over what Alkahest manages (ALK-US-0132).
    if let Some(args) = &s.extra_args {
        alkahest_store::check_extra_args(args).map_err(HttpError::bad_request)?;
    }
    Ok(())
}

/// `GET /alkahest/v1/models/{name}/recommended`.
pub(super) async fn recommended(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        let doc = blocking(move || {
            let (n, entry) = target_name(&catalog, &name)?;
            let overlays = catalog
                .overlays()
                .ok_or_else(|| HttpError::internal("this catalog has no overlay store"))?;
            let layer = overlays
                .recommended(&n)
                .map_err(|e| HttpError::from_store(&e))?;
            Ok(json!({
                "model": n.display_short(),
                "recommended": layer,
                "as_settings": layer.as_ref().map(|l| l.to_settings(None)),
                "trained_context_length": entry.as_ref().and_then(|e| e.info.context_length),
            }))
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct EstimateParams {
    pub(super) context_length: Option<u64>,
    pub(super) num_parallel: Option<u32>,
    pub(super) kv_cache_type_k: Option<String>,
    pub(super) kv_cache_type_v: Option<String>,
    pub(super) flash_attention: Option<bool>,
    /// `-1` all, `0` none, `n` layers; absent = automatic.
    pub(super) gpu_layers: Option<i32>,
}

/// The estimate document of `GET .../estimate` for a parsed GGUF header: request parameters
/// first, then the model's effective `settings` (local models; defaults for remote files),
/// against this machine's free VRAM and available RAM.
pub(super) fn estimate_document(
    model: &str,
    gguf: &Gguf,
    p: &EstimateParams,
    settings: &ModelSettings,
    system: Option<&alkahest_sysinfo::SystemInfo>,
    projector_bytes: Option<u64>,
    draft: bool,
) -> Result<Value, HttpError> {
    let accel = system.map_or(alkahest_sysinfo::Accelerator::Cpu, |s| s.best_accelerator());
    let profile = ModelProfile::from_gguf(gguf)
        .map_err(|e| HttpError::bad_request(format!("cannot estimate this model: {e}")))?;
    let kv = |q: &Option<String>, s: &Option<String>| -> Result<KvCacheType, HttpError> {
        match q.as_ref().or(s.as_ref()) {
            None => Ok(KvCacheType::default()),
            Some(t) => KvCacheType::parse(t).ok_or_else(|| {
                HttpError::bad_request(format!("unsupported cache type `{t}` for estimates"))
            }),
        }
    };
    let gpu_layers_setting = p.gpu_layers.or(settings.gpu_layers);
    let free_vram: u64 = system
        .map(|s| {
            s.gpus
                .iter()
                .map(|g| g.vram_free_bytes.unwrap_or(g.vram_total_bytes))
                .sum()
        })
        .unwrap_or(0);
    let policy = if !accel.is_gpu() {
        GpuLayers::None
    } else {
        match gpu_layers_setting {
            None => GpuLayers::Auto,
            Some(n) if n < 0 => GpuLayers::All,
            Some(0) => GpuLayers::None,
            Some(n) => GpuLayers::Count(n.unsigned_abs()),
        }
    };
    let context_length = p
        .context_length
        .or(settings.context_length)
        .unwrap_or(DEFAULT_CONTEXT_LENGTH);
    let cfg = EstimateConfig {
        context_length,
        num_parallel: p.num_parallel.or(settings.num_parallel).unwrap_or(1).max(1),
        cache_type_k: kv(&p.kv_cache_type_k, &settings.kv_cache_type_k)?,
        cache_type_v: kv(&p.kv_cache_type_v, &settings.kv_cache_type_v)?,
        // Unset is llama.cpp's `-fa auto`: on wherever the backend supports it.
        flash_attention: p
            .flash_attention
            .or(settings.flash_attention)
            .unwrap_or(true),
        mmproj_bytes: projector_bytes,
        // An automatic offload is placed by llama.cpp's `--fit`, which keeps back only
        // `max(1 GiB, 5%)` of the VRAM (ADR 0010); other placements use the 80% rule.
        vram_fraction: if policy == GpuLayers::Auto {
            alkahest_sched::admission::fit_vram_fraction(free_vram)
        } else {
            alkahest_sched::memory::DEFAULT_VRAM_FRACTION
        },
        draft,
        moe_cache: settings
            .moe_cache
            .as_deref()
            .and_then(alkahest_sched::memory::MoeCache::parse),
        gpu_layers: policy,
        free_vram_bytes: if policy == GpuLayers::None {
            0
        } else {
            free_vram
        },
        ..EstimateConfig::default()
    };
    let est = estimate(&profile, &cfg);
    let ram = system.map(|s| s.memory.available_bytes);
    Ok(json!({
        "model": model,
        "accelerator": accel.label(),
        "context_length": context_length,
        "num_parallel": cfg.num_parallel,
        "estimate": est,
        "free_vram_bytes": free_vram,
        "available_ram_bytes": ram,
        "fits": est.fits_split(
            ram.unwrap_or(u64::MAX),
            free_vram,
            alkahest_sched::memory::DEFAULT_VRAM_FRACTION,
            cfg.vram_fraction,
        ),
    }))
}

/// `GET /alkahest/v1/models/{name}/estimate`.
pub(super) async fn estimate_memory(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(p): Query<EstimateParams>,
) -> Response {
    let r = async {
        let catalog = service::catalog(&state)?;
        let ctx = admin(&state).ok();
        let global = global_defaults(&state);
        let doc = blocking(move || {
            let entry = catalog.resolve(&name).map_err(|e| not_found(e, &name))?;
            let eff = catalog
                .effective_settings(&entry, &ModelSettings::default(), &global, None)
                .map_err(|e| HttpError::from_store(&e))?;
            if entry.info.format != ModelFormat::Gguf {
                return Err(HttpError::bad_request(
                    "memory estimates are available for GGUF models",
                ));
            }
            let system = ctx.as_ref().map(|c| c.system());
            let accel = system
                .as_ref()
                .map_or(alkahest_sysinfo::Accelerator::Cpu, |s| s.best_accelerator());
            let req = LaunchRequest::from_catalog(&entry, &eff, accel, 0)
                .map_err(|e| HttpError::bad_request(e.to_string()))?;
            let gguf = Gguf::read_split_file(&req.model_path)
                .map_err(|e| HttpError::internal(format!("reading the GGUF header: {e}")))?;
            // Everything the engine loads next to the weights, as the scheduler counts it.
            let draft = req
                .draft_path
                .as_ref()
                .filter(|_| req.settings.draft != Some(false));
            let extra: Vec<&std::path::PathBuf> = req
                .projector_path
                .iter()
                .chain(draft)
                .chain(req.adapters.iter())
                .collect();
            let projector = (!extra.is_empty()).then(|| {
                extra
                    .iter()
                    .filter_map(|p| std::fs::metadata(p).ok())
                    .map(|m| m.len())
                    .sum::<u64>()
            });
            estimate_document(
                &entry.entry.name.display_short(),
                &gguf,
                &p,
                &eff.settings,
                system.as_ref(),
                projector,
                draft.is_some(),
            )
        })
        .await?;
        Ok(Json(doc).into_response())
    }
    .await;
    reply(&state, r)
}
