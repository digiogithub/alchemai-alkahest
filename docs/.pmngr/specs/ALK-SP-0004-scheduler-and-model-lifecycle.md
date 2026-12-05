---
id: ALK-SP-0004
type: spec
title: Scheduler and model lifecycle
status: backlog
labels: [sched]
created: 2026-10-16T22:37:34Z
updated: 2026-12-05T09:04:07Z
requirements:
  R1:
    status: backlog
    trace:
      code:
        - crates/alkahest-sched/src/scheduler.rs#Scheduler
        - crates/alkahest-sched/src/scheduler.rs#Lease
        - crates/alkahest-sched/src/backend.rs#CatalogBackend
      tests:
        - crates/alkahest-sched/tests/scheduler.rs#single_load
        - crates/alkahest-sched/tests/scheduler.rs#cancelled_request_does_not_cancel_the_load
        - crates/alkahest-sched/tests/end_to_end.rs#idle_unload_stops_the_real_engine_process
  R2:
    status: backlog
    trace:
      code:
        - crates/alkahest-sched/src/scheduler.rs#Scheduler
        - crates/alkahest-sched/src/scheduler.rs#SchedulerOptions
      tests:
        - crates/alkahest-sched/tests/scheduler.rs#idle_unload
        - crates/alkahest-sched/tests/scheduler.rs#keep_alive_zero_unloads_after_the_request
        - crates/alkahest-sched/tests/scheduler.rs#negative_keep_alive_keeps_the_model_forever
        - crates/alkahest-sched/tests/scheduler.rs#request_keep_alive_overrides_model_and_global
        - crates/alkahest-sched/tests/end_to_end.rs#idle_unload_stops_the_real_engine_process
  R3:
    status: backlog
    trace:
      code:
        - crates/alkahest-sched/src/memory.rs#MemoryEstimate
        - crates/alkahest-sched/src/memory.rs#MemoryEstimate::fits_split
        - crates/alkahest-sched/src/memory.rs#ModelProfile
        - crates/alkahest-sched/src/memory.rs#estimate_ggml
        - crates/alkahest-sched/src/memory.rs#auto_placement
        - crates/alkahest-sched/src/admission.rs#placement
        - crates/alkahest-sched/src/admission.rs#fit_target_mib
        - crates/alkahest-sched/src/admission.rs#vram_fraction
        - crates/alkahest-sched/src/admission.rs#fit_vram_fraction
        - crates/alkahest-sched/src/admission.rs#strata_estimate
        - crates/alkahest-sched/src/admission.rs#strata_experts_arg
        - crates/alkahest-sched/src/admission.rs#strata_reserve_mib
        - crates/alkahest-sched/src/strata.rs#placement
        - crates/alkahest-sched/src/admission.rs#pick_victim
        - crates/alkahest-sched/src/admission.rs#SystemMemoryProbe
        - crates/alkahest-sched/src/scheduler.rs#admit
        - crates/alkahest-core/src/config.rs#MemoryFraction
        - crates/alkahest-sysinfo/src/memory.rs#MemoryMonitor
        - crates/alkahest-sysinfo/src/nvidia.rs#Session
        - crates/alkahest-gguf/src/reader.rs#Gguf::tensor_sizes
      tests:
        - crates/alkahest-sched/tests/memory.rs#admission_uses_the_fraction_of_free_memory
        - crates/alkahest-sched/tests/memory.rs#hybrid_model_keeps_kv_only_in_attention_blocks_and_counts_recurrent_state
        - crates/alkahest-sched/tests/memory.rs#encoder_only_model_has_no_kv_cache
        - crates/alkahest-sched/tests/memory.rs#tied_embeddings_put_a_copy_of_the_input_embedding_on_the_gpu
        - crates/alkahest-sched/tests/memory.rs#whisper_estimate_follows_the_published_memory_table
        - crates/alkahest-sched/tests/memory.rs#moe_overflow_keeps_the_first_experts_in_ram
        - crates/alkahest-sched/tests/memory.rs#moe_cache_keeps_every_expert_in_ram_and_caches_the_rest
        - crates/alkahest-sched/tests/memory.rs#sliding_window_blocks_keep_a_window_of_kv
        - crates/alkahest-sched/tests/memory.rs#drafter_context_is_charged_on_the_gpu
        - crates/alkahest-sched/tests/admission.rs#eviction
        - crates/alkahest-sched/tests/admission.rs#busy_models_until_the_timeout_give_503_with_the_estimate
        - crates/alkahest-sched/tests/admission.rs#max_loaded_evicts_least_recently_used_idle_model
        - crates/alkahest-sched/tests/admission.rs#automatic_gpu_layers_offload_what_fits
        - crates/alkahest-sched/tests/admission.rs#fit_target_leaves_the_reserve_and_the_drafter_context
        - crates/alkahest-sched/tests/admission.rs#fitted_models_keep_back_one_gib_or_five_percent
        - crates/alkahest-sched/tests/admission.rs#strata_places_experts_within_the_budget
        - crates/alkahest-sched/src/strata.rs#measured_points_give_the_measured_caps_and_totals
        - crates/alkahest-core/src/config.rs#memory_fraction_is_configurable_and_validated
        - crates/alkahest-gguf/tests/gguf_reader.rs#unknown_tensor_types_are_sized_by_their_offsets
        - crates/alkahest/tests/gpu_vram.rs#nvml_reports_the_vram_of_a_cuda_llama_server
  R4:
    status: backlog
    trace:
      code:
        - crates/alkahest-sched/src/scheduler.rs#QueueTicket
        - crates/alkahest-sched/src/scheduler.rs#QueueStatus
      tests:
        - crates/alkahest-sched/tests/queue.rs#queue_full
        - crates/alkahest-sched/tests/queue.rs#parallel_slots_bound_concurrency
        - crates/alkahest-sched/tests/queue.rs#waiting_requests_are_served_in_arrival_order
        - crates/alkahest-sched/tests/queue.rs#a_cancelled_request_leaves_the_queue
  R5:
    status: backlog
    trace:
      code:
        - crates/alkahest-sched/src/scheduler.rs#Scheduler
        - crates/alkahest/src/ps_cmd.rs#stop
        - crates/alkahest-client/src/lib.rs#Client
        - crates/alkahest-api/src/admin.rs#unload
      tests:
        - crates/alkahest-sched/tests/scheduler.rs#stop
        - crates/alkahest-sched/tests/queue.rs#stop_fails_requests_queued_for_a_slot
        - crates/alkahest/tests/ps.rs#ps_lists_nothing_and_stop_refuses_an_idle_model
        - crates/alkahest/tests/serve_inference.rs#real_engine_answers_generate_chat_completions_and_embeddings
        - crates/alkahest-api/tests/admin.rs#snapshot_unload_and_metrics
  R6:
    status: backlog
    trace:
      code:
        - crates/alkahest-engine/src/supervisor/mod.rs#EngineHandle
        - crates/alkahest-engine/src/supervisor/mod.rs#ExitInfo
        - crates/alkahest-engine/src/supervisor/restart.rs#RestartTracker
        - crates/alkahest-sched/src/scheduler.rs#Lease
      tests:
        - crates/alkahest-engine/tests/supervisor.rs#crash
        - crates/alkahest-engine/tests/supervisor.rs#killed_engine_is_detected
        - crates/alkahest-engine/tests/supervisor.rs#exit_before_ready_reports_status_and_stderr
        - crates/alkahest-sched/tests/scheduler.rs#crash
        - crates/alkahest-sched/tests/scheduler.rs#crash_loop_gives_up
  R7:
    status: backlog
    trace:
      code:
        - crates/alkahest-sched/src/metrics.rs#ModelStatus
        - crates/alkahest-sched/src/metrics.rs#render_prometheus
        - crates/alkahest-sched/src/scheduler.rs#Scheduler
        - crates/alkahest-api/src/ollama/models.rs#ps
        - crates/alkahest-api/src/admin.rs#events
        - crates/alkahest/src/ps_cmd.rs#ps
        - crates/alkahest-sched/src/scheduler.rs#load_progress
        - crates/alkahest-sched/src/scheduler.rs#Scheduler::kill
        - crates/alkahest-sysinfo/src/utilization.rs#UtilizationMonitor
        - crates/alkahest-api/src/admin/runtime.rs#snapshot
      tests:
        - crates/alkahest-sched/tests/metrics.rs#ps
        - crates/alkahest-sched/tests/metrics.rs#counters_and_prometheus_text
        - crates/alkahest-sched/tests/metrics.rs#usage_and_tokens_per_second
        - crates/alkahest-api/tests/ollama.rs#ollama_client_list_show_and_ps
        - crates/alkahest-api/tests/admin.rs#status_events_follow_the_scheduler
        - crates/alkahest/tests/ps.rs#ps_lists_nothing_and_stop_refuses_an_idle_model
        - crates/alkahest/tests/serve_inference.rs#real_engine_answers_generate_chat_completions_and_embeddings
        - crates/alkahest-sched/tests/metrics.rs#loading_models_report_estimated_progress
        - crates/alkahest-api/tests/admin.rs#utilization_and_forced_kill
        - crates/alkahest/tests/serve_tools.rs#forced_tool_calls_parse_on_a_small_hermes_model
---

## Purpose

Load models on demand, keep them while used, unload idle ones and never overcommit memory.

## Scope

Covers load, keep-alive, admission, eviction, queues, stop, crash handling and runtime status. Engines are [[ALK-SP-0003]].

Plan: [[plan/alkahest-v1-plan]]

## Requirements

### ALK-SP-0004.R1 — On-demand load

WHEN a request names a model that is not loaded, the scheduler SHALL start its engine, wait for health, and serve the request; concurrent requests for a model being loaded SHALL wait for the same load.

#### Scenario: single load
- **WHEN** three requests arrive for an unloaded model
- **THEN** one engine process starts and all three are served

### ALK-SP-0004.R2 — Keep-alive unload

The scheduler SHALL unload a model after it has been idle for its keep-alive (default 5 minutes, configurable globally and per model, overridable per request with `keep_alive`); a negative value SHALL keep it loaded and 0 SHALL unload it after the request.

#### Scenario: idle unload
- **WHEN** a model is idle for longer than its keep-alive
- **THEN** its process exits and its memory is freed

### ALK-SP-0004.R3 — Memory-aware admission and eviction

Before loading, the scheduler SHALL estimate the model's RAM and VRAM need and, if it does not fit within the configured fraction of free memory (`[scheduler] memory_fraction`, default 0.8) or the max loaded models limit, evict idle models least recently used first; if it still does not fit it SHALL answer 503 with the reason. When the engine measures its own GPU placement (an automatic GGUF offload placed by llama.cpp `--fit`), the VRAM reserve SHALL be `max(1 GiB, 5%)` of the usable VRAM instead of the configured fraction; RAM always uses the configured fraction (ADR 0011). For an engine that places a MoE model itself (Strata, ADR 0009), admission SHALL size the expert cap so the engine's VRAM fits the configured fraction, charge what that placement uses (all weights in RAM, pinned), and pass a VRAM reserve that keeps the engine inside the charge.

#### Scenario: eviction
- **WHEN** a new model does not fit and an idle model is loaded
- **THEN** the idle model is unloaded first

#### Scenario: fitted placement keeps a small reserve
- **WHEN** a GGUF model with automatic GPU placement loads on a GPU with 24 GiB free
- **THEN** llama.cpp is asked to leave `max(1 GiB, 5%)` free (`--fit-target 1229`)

#### Scenario: Strata expert cap follows the budget
- **WHEN** Inkling 2 Mini loads on Strata with 12.625 GB of usable VRAM
- **THEN** `--vram-experts-gb 4` is passed and 10.1 GB of VRAM is charged

### ALK-SP-0004.R4 — Queues and concurrency

Each loaded model SHALL accept up to its configured parallel slots and queue further requests up to a maximum depth (default 512), answering 503 `server busy` beyond it.

#### Scenario: queue full
- **WHEN** the queue for a model is full
- **THEN** the next request gets 503

### ALK-SP-0004.R5 — Manual stop

`alkahest stop <model>` and the admin API SHALL unload a model immediately, failing its queued requests with a clear error.

#### Scenario: stop
- **WHEN** the user stops a loaded model
- **THEN** the process exits and `alkahest ps` no longer lists it

### ALK-SP-0004.R6 — Crash handling

WHEN an engine process dies, the scheduler SHALL fail its in-flight requests with 502, record the exit status and stderr tail, and reload the model on the next request.

#### Scenario: crash
- **WHEN** the engine process is killed
- **THEN** in-flight requests get 502 and the next request reloads the model

### ALK-SP-0004.R7 — Runtime status

For every loaded model the system SHALL report processor split (CPU/GPU percent), RAM and VRAM used, context length, engine, in-flight and queued requests and the unload deadline, through `alkahest ps`, `/api/ps` and the admin API.

#### Scenario: ps
- **WHEN** a model is loaded on GPU
- **THEN** `alkahest ps` shows `100% GPU`, VRAM and UNTIL
