# API reference

One server, several dialects. Base URL `http://127.0.0.1:11435`. Which key a remote caller needs
is described in [Serving and security](../guide/serving.md); on loopback none is needed by
default. Send keys as `Authorization: Bearer <key>` or `x-api-key: <key>`.

The `model` field of every request is a [model reference](../guide/models.md). A model is loaded
on demand; a request for a model that does not exist is `404` with `model 'x' not found, try
pulling it first`, in the error shape of the dialect. A model that cannot do what is asked
(chat with a completion-only model, an image to a text model, tools to a model without tool
support) is a `400` that says why.

Errors always use the format of the family of the route: `{"error": "..."}` for `/api/*`,
`{"error": {"message", "type", "param", "code"}}` for `/v1/*` and Anthropic's `{"type":
"error", ...}` for `/v1/messages`, including errors produced by the HTTP layer itself (404,
405, 413, 408, 500). The official Ollama, OpenAI and Anthropic SDKs are tested against the
server (`scripts/conformance.sh`).

## Ollama native API

| Route | Notes |
|---|---|
| `POST /api/generate` | streaming (NDJSON) or `stream: false`; `system`, `template`, `raw`, `options`, `keep_alive`, `format` (`json` or a schema), `images`, `suffix` (fill-in-the-middle through the engine's infill), `logprobs` / `top_logprobs` |
| `POST /api/chat` | messages, `tools`, `think`, `format`, `options`, `keep_alive`, `logprobs` / `top_logprobs`; the model's own system prompt is prepended unless the conversation starts with one |
| `POST /api/embed`, `POST /api/embeddings` | batch (`input` array) and legacy single prompt |
| `GET /api/tags` | local models |
| `POST /api/show` | details, template, parameters, licence, capabilities |
| `GET /api/ps` | loaded models with `expires_at` and `size_vram` |
| `POST /api/pull` | streaming progress |
| `POST /api/copy`, `DELETE /api/delete` | models of the Ollama store are read-only (403) |
| `HEAD`, `POST /api/blobs/:digest` | upload a GGUF into the Alkahest store, verified against the digest (no body size limit) |
| `POST /api/create` | from a model (`from`) or one uploaded GGUF (`files`; a diffusion model may list its components too: `ae`/`vae`, `clip_l`, `clip_g`, `t5xxl` files by name, or `llm:<file>`), with `template`, `system`, `parameters`, `license`, `adapters` (uploaded GGUF LoRAs), or a Modelfile with `FROM`, `PARAMETER`, `TEMPLATE`, `SYSTEM`, `LICENSE`, `ADAPTER` (a blob digest); `MESSAGE`, quantisation and safetensors imports answer 400 |
| `GET /api/version`, `GET /` | version; `/` answers "Alkahest is running" |

`pull`, `copy`, `create`, blob uploads and `delete` need the admin scope for remote callers.

## OpenAI-compatible API

| Route | Notes |
|---|---|
| `POST /v1/chat/completions` | streaming with `data: [DONE]`; `tools`, `tool_choice`, `response_format` (JSON mode and JSON schema), image parts for vision models, `seed`, `stop`, `logprobs`; `n` other than 1 is a 400; usage is included when the client asks with `stream_options` |
| `POST /v1/completions` | text completion |
| `POST /v1/responses`, `GET`/`DELETE /v1/responses/{id}` | Responses API: `instructions`, string or item `input`, function tools, `previous_response_id`, `text.format`, `reasoning.effort`, streaming events with sequence numbers. Hosted tools, `background` and `truncation: auto` are not supported |
| `POST /v1/embeddings` | `encoding_format` `float` or `base64`, `dimensions` |
| `GET /v1/models`, `GET /v1/models/{id}` | models the caller's key may use; ids may contain slashes |
| `POST /v1/audio/transcriptions`, `POST /v1/audio/translations` | speech to text on whisper.cpp; `response_format` `json`, `text`, `verbose_json`, `srt`, `vtt` |
| `POST /v1/audio/speech` | text to speech on `ptts-openai-server` (Phonon); `response_format` `wav` (default, 16-bit mono 24 kHz, streamed), `pcm`, `mp3`, `opus`; `input` ≤ 4096 characters; `speed` 1 only; `instructions` refused |
| `GET /v1/audio/voices?model=` | voices of a speech model (`/api/show` also returns them as `voices`) |
| `POST /v1/images/generations` | stable-diffusion.cpp; `prompt`, `size`, `n`, `response_format: b64_json` (URL responses and edits are not supported) |
| `POST /v1/rerank` | Jina/Cohere shape: `query`, `documents` (strings or `{text}`), `top_n`, `return_documents`; needs a rerank model |

Vision: images in chat requests as data URLs or `http(s)` URLs. URLs that resolve to private
networks are refused (server-side request forgery protection; see
`ALKAHEST_IMAGE_FETCH_ALLOW_PRIVATE`), as are `file://` URLs and oversized or non-image content.

Embedding and rerank models truncate inputs to the model's context instead of failing.

Python:

```python
from openai import OpenAI
c = OpenAI(base_url="http://127.0.0.1:11435/v1", api_key="alk_...")
r = c.embeddings.create(model="all-minilm", input=["hello", "world"])
```

## Anthropic Messages API

| Route | Notes |
|---|---|
| `POST /v1/messages` | `system` (string or blocks), text, image, document and tool blocks, `tools`/`tool_choice`, `thinking`, `max_tokens` (required), streaming events (`message_start` ... `message_stop`) |
| `POST /v1/messages/count_tokens` | token count of a request |

Server tools (such as web search) are refused with 400. Point the Anthropic SDK at it with
`base_url="http://127.0.0.1:11435"`.

```python
import anthropic
c = anthropic.Anthropic(base_url="http://127.0.0.1:11435", api_key="alk_...")
m = c.messages.create(model="llama3.2:3b", max_tokens=200,
                      messages=[{"role": "user", "content": "Hello"}])
```

## Decision API

For classification and routing with a decision model (such as `tev1`): the model answers
structured questions by scoring candidate tokens (logits), so answers are deterministic and come
with probabilities.

| Route | Shape |
|---|---|
| `POST /v1/systemone` | Ollama 0.35 / llama-server body: `model`, `state`, `questions` as a map of `choice`, `noul` (yes/no/unknown) and `score` questions |
| `POST /v1/decisions` | OpenAI Decisions shape: `input` (text or messages with `input_text` and `input_image`), ordered `questions` of type `predicate`, `choice` (with `choices[{value, description}]`) and `score`; answers with `probability` and `usage` |

```sh
curl http://127.0.0.1:11435/v1/decisions -d '{
  "model": "tev1:0.8b",
  "input": "I was charged twice for my order.",
  "questions": [
    {"type": "choice", "name": "route", "instructions": "Which team handles this?",
     "choices": [{"value": "billing"}, {"value": "shipping"}, {"value": "technical"}]},
    {"type": "predicate", "instructions": "Is the customer angry?"}
  ]}'
```

## Health and metrics

| Route | Notes |
|---|---|
| `GET /healthz` | liveness, never needs a key |
| `GET /metrics` | Prometheus text format |

## Admin API

Under `/alkahest/v1/`, described by an OpenAPI 3.1 document served at
`/alkahest/v1/openapi.json` (the authoritative, always current list). Every route needs the
`admin` scope for remote callers. It is what the desktop app uses.

Loopback trust does not extend to web pages. An admin request without a verified key is
refused (403) when it carries an `Origin` that is neither the server's own nor an explicit
`server.cors_origins` entry (`*` does not count), when `Sec-Fetch-Site` is `cross-site` or
`same-site`, or, from loopback, when `Host` is not `localhost`, a loopback address or the
configured bind host (DNS rebinding). Admin requests with a body must be
`Content-Type: application/json` (400 otherwise). Command-line tools and the desktop app
(which send JSON and no browser headers) are not affected.

| Area | Routes |
|---|---|
| System | `GET info`, `GET ps` (with an estimated `load_progress` while a model loads, CPU and GPU `utilization`, engine `cpu_percent`), `GET events` (server-sent events: scheduler `status`, `job`, `request` and `catalog` updates), `POST unload`, `POST models/{name}/kill` (SIGKILL a hung engine), `GET requests` (recent inference requests: route, model, key, tokens, duration, status; never content), `GET utilization` |
| Models | `GET models`, `GET/DELETE models/{name}`, `POST models/import` (see [Local imports](#local-imports)), `POST copy`, `GET/PUT/DELETE models/{name}/settings`, `GET models/{name}/recommended`, `GET models/{name}/estimate` (memory estimate; KV cache types f32, f16, bf16, q8_0, q5_1, q5_0, q4_1, q4_0, iq4_nl) |
| Downloads | `POST/GET pulls`, `DELETE pulls/{id}`, `GET jobs`, `GET jobs/{id}`, `GET jobs/{id}/log` (output tail, source build log), `POST jobs/{id}/cancel`, `DELETE jobs/{id}` |
| Discovery | `GET hf/search`, `GET hf/model`, `GET hf/files`, `GET hf/estimate` (memory estimate of a quant before download), `GET/PUT/DELETE hf/token`, `GET ollama/search`, `GET ollama/tags` (tags of a library model), `GET catalog/search` (git catalog model entries, one row per tag: `q`, `catalog`, `limit`) |
| Catalogs | `GET catalogs`, `POST catalogs`, `PATCH catalogs/{name}`, `DELETE catalogs/{name}`, `POST catalogs/sync`, `POST catalogs/{name}/sync`, `PUT/DELETE catalogs/{name}/token`, `GET catalog/models/{ns}/{model}`; see [Git catalogs](#git-catalogs) |
| Engines | `GET engines`, `POST engines/install` (`with`, `native`), `DELETE engines/{id}` (409 while a loaded model runs on the build), `POST engines/reload`, `GET/PUT engines/{id}/override` (executable path and extra arguments, applied on restart); listings carry `bundled`, `download_bytes`, `origin`, `origin_commit`, `native`, `native_stale` and `dependencies` |
| Keys | `GET keys`, `POST keys` (the secret is returned once), `DELETE keys/{id}` |
| Settings | `GET/PUT settings/network`, `GET/PUT settings/server` (`catalog_limits` applies at once) |
| Logs | `GET logs/engines`, `GET logs/engines/{name}`, `GET logs/server` |

### Local imports

`POST /alkahest/v1/models/import` registers a model from a file or folder **of the server
machine**, as `alkahest import` does: body `{"path": "/abs/path/model.gguf", "name"?: "mine",
"link"?: false}`. `path` is an absolute path to a `.gguf` file, a folder with one GGUF model
(split shards, `mmproj` projector, `Modelfile`) or a Hugging Face safetensors folder. The answer
is `202 {"job", "created"}` with an `import` job (`200` with the running job when the same path
is already being imported); its `phase` is `hashing` (link mode) or `copying`, then
`installing`; `completed`/`total` count bytes over all files; the `result` of a completed job
is `{"name", "reference", "digest", "format", "mode", "files": [{"path", "digest", "size",
"how"}], "copied"}`, `how` being `copied`, `present`, `hardlinked` or `symlinked`.

Only keyless loopback callers may use it (the path is read on the server): any other caller,
even with an admin key, gets `403`. Remote clients upload the bytes instead with
`POST /api/blobs/:digest` and `POST /api/create`.

### Git catalogs

The catalog routes manage the `[[catalogs]]` sources of the server's configuration file (the
`--config` file, else the user configuration file) and their snapshots, as `alkahest catalog`
does. Each edit starts from the file (a source added with the CLI while the server runs is
kept), keeps the file's comments and applies at once: the next engine listing, catalog
search, pull or background refresh sees them, without a restart. A remote caller needs an API
key with the `admin` scope, like every admin route.

| Route | Request | Response |
|---|---|---|
| `GET catalogs` | | `{"catalogs": [row], "limits", "default_limits", "file", "auto_sync", "keyring_service", "token_env"}`; a row has `position` (1 = lowest layer), `name`, `url`, `ref`, `subdir`, `pin`, `enabled`, `refresh_interval`, `official`, `commit`, `fetched_at`, `checked_at`, `error_at`, `last_error`, `error_reported`, `load_error`, `engines`, `models`, `warnings`, `status`, `token_present`, `token_source` (`env`, `keyring`, `mismatch` = a token exists but belongs to another host and is not used, `none`), `syncing` (the same rows as `alkahest catalog ls --json`) |
| `POST catalogs` | `{"name", "url", "ref"?, "subdir"?, "pin"?, "refresh_interval"?, "enabled"?, "sync"?}` | `201 {"catalog": row, "job": job or null}`. The catalog goes last in the layer order. `sync: true` starts its sync job. A `token` field is refused: use `PUT catalogs/{name}/token`. `409` when a token stored for an earlier catalog of this name belongs to another host, unless `"replace_token": true` (which deletes it). `file://` URLs only from loopback callers |
| `PATCH catalogs/{name}` | any of `{"enabled", "ref", "subdir", "pin", "refresh_interval"}`; `"pin": null` unpins | `{"catalog": row}`. The URL and the name cannot change (remove and add instead) |
| `DELETE catalogs/{name}?delete_token=true` | | `{"catalog", "result": "removed" or "disabled", "snapshot_deleted", "token_deleted"}`. `official` is disabled, never removed, and keeps its snapshot. `delete_token=true` also clears the keyring entry |
| `POST catalogs/sync` | | `202 {"job", "created"}`: a `catalog_sync` job over every enabled catalog |
| `POST catalogs/{name}/sync` | | `202 {"job", "created"}`; `409` for a disabled catalog |
| `PUT catalogs/{name}/token` | `{"token": "..."}` | `{"catalog", "token_present", "token_source", "shadowed_by_env"}`. Stored in the server's OS keyring (service `alkahest`, user `catalog:<name>`). The token is never returned, logged or echoed in an error. It is bound to the `host:port` of the catalog's URL and never sent to another host: re-adding the name with another URL, or editing the URL in the file, does not re-target it (`token_source: "mismatch"`). `ALKAHEST_CATALOG_TOKEN_<NAME>` serves only the source of that name the server started with |
| `DELETE catalogs/{name}/token` | | `{"catalog", "token_present", "token_source"}` |
| `GET catalog/models/{ns}/{model}?catalog=` | | `{"name", "reference", "description", "license", "homepage", "tags", "default_tag", "catalog", "commit", "variants": [...]}`; a variant has `tag`, `reference`, `default`, `format`, `quant`, `engine`, `engine_resolved`, `engine_build` (`engine`, `installed`, `version`, `variant`, `path`, `native`, `native_stale`), `template`, `template_text`, `template_format`, `params`, `size`, `files` (`kind`, `filename`, `size`, `sha256`, `sha256_short`, `urls`, `auth`), `catalog`, `commit`, `pulled` |

A sync job reports its step as the job `phase`, prefixed with the catalog name: `resolving
ref`, `reading directory`, `downloading changed files n / m` (with `completed` / `total`
counting files), `extracting archive`, `validating`. A failed sync fails the job and keeps the
previous snapshot.

The background refresh of `serve` (off with `ALKAHEST_CATALOG_AUTO_SYNC=0`) publishes a
`catalog` event on `GET events` the first time a catalog's sync fails:
`{"kind": "sync_failed", "catalog", "error", "error_at", "retry_after_secs",
"snapshot_in_use"}`. Further failures of the same catalog are not announced again until a sync
succeeds.

`PUT settings/server` accepts `{"catalog_limits": {"max_snapshot_bytes", "max_file_bytes",
"max_archive_bytes"}}` (bytes; `null` resets a field; at most 1 GiB, 256 MiB and 4 GiB); `GET settings/server` returns
`catalog_limits` and `catalog_limits_default`. The limits apply to the next sync at once.

`POST engines/install` takes `with: ["<dependency id>"]` (optional dependencies of the variant
for the server's platform) and `native: true` (the native variant of the server's CPU, built
from source; not combined with `variant`).

## Compatibility notes

- Model names containing `/` and `:` work in all dialects (`hf.co/org/repo:Q4_K_M`).
- `keep_alive` is accepted by the Ollama and decision routes; OpenAI and Anthropic clients use
  the server default or the model's setting.
- Request fields the engine understands but the dialect does not define pass through to the
  engine, so new sampler options usually work without a server update.
- Tokens used are counted per API key (`alkahest keys ls`) and in `/metrics`.
