---
id: ALK-SP-0010
type: spec
title: Model classification and optimization defaults
status: backlog
labels: [gguf, config]
created: 2026-10-16T22:37:40Z
updated: 2026-12-05T18:47:32Z
requirements:
  R1:
    status: backlog
    trace:
      code:
        - crates/alkahest-gguf/src/classify.rs#classify
        - crates/alkahest-gguf/src/accessors.rs#is_decision_model
        - crates/alkahest-store/src/meta.rs#DecisionInfo
      tests:
        - crates/alkahest-gguf/tests/classify.rs#known_models_table
        - crates/alkahest-gguf/tests/classify.rs#ollama_decision_capability_is_decision
        - crates/alkahest-gguf/tests/classify.rs#systemone_template_is_decision
        - crates/alkahest-gguf/tests/classify.rs#decision_model_tag_is_decision
        - crates/alkahest-store/tests/catalog.rs#ollama_decision_models_are_classified_decision
  R2:
    status: backlog
    trace:
      code:
        - crates/alkahest-gguf/src/accessors.rs#Gguf
        - crates/alkahest-gguf/src/reader.rs#Gguf
        - crates/alkahest-engine/src/llama_cpp.rs#template_source
        - crates/alkahest-engine/src/llama_cpp.rs#builtin_template_for_go
      tests:
        - crates/alkahest-gguf/tests/gguf_reader.rs#template_gives_tools_and_thinking
        - crates/alkahest-gguf/tests/gguf_reader.rs#reads_v3_header_metadata_and_tensors
        - crates/alkahest-engine/tests/llama_cpp.rs#template_precedence_follows_adr_0001
  R3:
    status: backlog
    trace:
      code:
        - crates/alkahest-hf/src/recommended.rs#RecommendedParams
        - crates/alkahest-hf/src/recommended.rs#METADATA_CONTEXT_CAP
        - crates/alkahest-hf/src/client.rs#HfClient
        - crates/alkahest-desktop/src/model_settings.rs#recommended_settings
      tests:
        - crates/alkahest-hf/src/recommended.rs#sampling_defaults_match_the_qwen3_card
        - crates/alkahest-hf/src/recommended.rs#trained_context_is_capped_but_card_advice_is_kept
        - crates/alkahest-hf/tests/recommended.rs#gguf_repo_falls_back_to_the_base_model
        - crates/alkahest-desktop/src/model_settings.rs#sampling_defaults
  R4:
    status: backlog
    trace:
      code:
        - crates/alkahest-store/src/overlay.rs#resolve
        - crates/alkahest-store/src/overlay.rs#ModelOverlays
        - crates/alkahest-store/src/catalog.rs#Catalog
        - crates/alkahest/src/model_config_cmd.rs#run
      tests:
        - crates/alkahest-store/tests/overlay.rs#precedence
        - crates/alkahest-store/src/overlay.rs#precedence_is_request_model_recommended_global
        - crates/alkahest/tests/models.rs#config_model_set_show_unset
  R5:
    status: backlog
    trace:
      code: [crates/alkahest-sched/src/memory.rs#estimate]
      tests: [crates/alkahest-sched/tests/memory.rs#kv_q8_halves_the_kv_part]
---

## Purpose

Know what each model is and run it with sensible, recommended settings by default.

## Scope

Covers kind classification, defaults from metadata and model cards, the per-model configuration overlay and memory estimation.

Plan: [[plan/alkahest-v1-plan]]

## Requirements

### ALK-SP-0010.R1 — Kind classification

The system SHALL classify each model as chat, completion, embeddings, rerank, vision, speech-to-text, text-to-speech, image, video or decision, and its format as GGUF or vLLM-ready safetensors, from GGUF metadata, Ollama config and HF `pipeline_tag` and library.

#### Scenario: embedding
- **WHEN** nomic-embed-text is classified
- **THEN** kind is embeddings

### ALK-SP-0010.R2 — Defaults from GGUF metadata

The system SHALL derive trained context length, chat template, tool-call support and thinking support from GGUF metadata.

#### Scenario: template
- **WHEN** a GGUF with `tokenizer.chat_template` is loaded
- **THEN** the engine is started with jinja templating

### ALK-SP-0010.R3 — Recommended parameters from model cards

WHEN a model comes from Hugging Face, the system SHALL read `generation_config.json` and recommended settings from the model card and store them as the model's recommended defaults. WHEN the card recommends no context length, the recommended context SHALL be the trained context capped at 32,768 tokens (`METADATA_CONTEXT_CAP`, ALK-US-0163).

#### Scenario: sampling defaults
- **WHEN** a Qwen3 GGUF is pulled
- **THEN** temperature, top_p, top_k and min_p defaults match the card

#### Scenario: trained context capped
- **WHEN** a GGUF trained for 1,048,576 tokens is pulled and its card recommends no context
- **THEN** the recommended context length is 32,768, and a context the card recommends is kept as stated

### ALK-SP-0010.R4 — Configuration overlay and precedence

Each model SHALL have an editable configuration file, and effective settings SHALL resolve request > model configuration > recommended defaults > global configuration.

#### Scenario: precedence
- **WHEN** a request sets `num_ctx` and the model config sets another value
- **THEN** the request value is used

### ALK-SP-0010.R5 — Memory estimation

The system SHALL estimate RAM and VRAM for a model from weights size, layers offloaded, context length, KV cache types and parallel slots, within 15% of measured usage on the reference models.

#### Scenario: kv q8
- **WHEN** KV cache switches from f16 to q8_0
- **THEN** the KV part of the estimate halves
