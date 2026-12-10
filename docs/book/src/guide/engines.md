# Engines and recipes

Alkahest does not run inference itself. It starts an **engine** as a separate process per loaded
model, speaks HTTP to it, translates the API dialects and supervises it (health checks, restart
rules, clean shutdown, no orphans). Engines are installed from **recipes**.

| Engine id | Runs | Notes |
|---|---|---|
| `llama-cpp` | any GGUF model: chat, completion, embeddings, rerank, vision | mainline llama.cpp; the default engine |
| `prism-llama-cpp` | Bonsai ternary models (`PQ2_0`, `PTQ1_0` quantisations) | the PrismML fork of llama.cpp |
| `vllm` | safetensors snapshots | Linux with NVIDIA, experimental on Apple Silicon; a Python virtual environment |
| `whisper-cpp` | speech-to-text (`/v1/audio/transcriptions`) | upstream publishes no binaries, so it builds from source |
| `stable-diffusion-cpp` | image generation (`/v1/images/generations`) | prebuilt for most platforms |
| `ptts-openai-server` | text-to-speech (`/v1/audio/speech`) | Phonon; built from source with Cargo |
| `strata` | Inkling 2 MoE models, chat only | opt-in; experts tiered over VRAM and RAM ([below](#strata-moe-models-that-do-not-fit-in-vram)) |
| `lamq` | LookAtMyQuant packs, chat only | Linux with NVIDIA (Ampere or newer), Apple Silicon; a Python virtual environment ([below](#lookatmyquant-packs)) |

Next to these, recipes can define [fork engines](#fork-engines): performance forks of llama.cpp
(or of another engine) that install side by side with mainline and run only for the models
that ask for them.

```sh
alkahest engines ls                  # installed and installable engines
alkahest engines info llama-cpp      # versions, variants, requirements, what is installed
alkahest engines install llama-cpp   # the best build for this machine
alkahest engines rm llama-cpp --version b11669
```

## Which engine runs a model

Alkahest chooses; you only override. In order:

1. the model's own `engine` setting (`alkahest config model <m> set engine=prism-llama-cpp`,
   optionally pinned: `engine=llama-cpp@b11669`);
2. image and video kinds run on stable-diffusion.cpp, speech-to-text on whisper.cpp;
3. LookAtMyQuant packs run on `lamq`, safetensors snapshots on vLLM;
4. `PQ2_0` and `PTQ1_0` quantisations run on the PrismML fork;
5. every other GGUF runs on mainline llama.cpp.

Rules 2 to 5 only ever pick the built-in engines above, and never `strata`. A
[fork engine](#fork-engines) or [Strata](#strata-moe-models-that-do-not-fit-in-vram) runs a
model only when that model's `engine` setting names it (set by hand, or by a catalog variant
that names the engine).

If the engine a model needs is missing, the request fails with the exact command that installs
it (`alkahest engines install prism-llama-cpp`). Set `engines.auto_install = true` to let the
server install it on first use instead; this is off by default because it downloads executables.

## Accelerators and variants

A recipe has one **variant** per accelerator. Without `--variant`, Alkahest detects the hardware
(`alkahest sysinfo` shows what it sees) and installs the best match.

| Variant | Hardware | Needs on the host |
|---|---|---|
| `cpu` | everything | nothing; SIMD backends are chosen at run time |
| `cuda12.8`, `cuda13.x` | NVIDIA, Linux | a driver for that CUDA version and the CUDA runtime libraries (below) |
| `cuda12.4` | NVIDIA, Windows | a driver for CUDA 12.4+, the CUDA DLLs |
| `vulkan` | any GPU with a Vulkan 1.x driver | the Vulkan loader and driver |
| `rocm` | AMD, Linux and Windows | ROCm / HIP |
| `metal` | Apple Silicon | nothing (built into the macOS archive) |
| `sycl` | Intel oneAPI | installed on request only, never picked automatically |
| `cpu-native` | this machine's CPU | built from source on request (`--native`); git, cmake, ninja |
| `cuda-native` | this machine's NVIDIA GPUs | built from source on request (`--native` on a CUDA host); also the CUDA toolkit (`nvcc`) |

Several versions and variants can be installed side by side under
`<data dir>/engines/<id>/<version>-<variant>/`. Engines in the data directory win over the
bundled copy shipped in packages.

### CUDA runtime libraries

Upstream CUDA builds do not include `libcudart` and `libcublas`. Either install the CUDA runtime
system-wide (the toolkit or your distribution's runtime packages), or let Alkahest unpack the
runtime next to the engine:

```sh
alkahest engines install llama-cpp --variant cuda12.8 --with-runtime   # +150 to 600 MB
```

### Building from source

```sh
alkahest engines install llama-cpp --from-source    # needs git, cmake and ninja
```

Every variant carries the source build steps for its accelerator. A recipe without a prebuilt
archive for your platform (whisper.cpp today) builds from source automatically; the CUDA build
needs `nvcc`, the Vulkan build `glslc`.

**Native builds.** The portable builds run on any CPU and any GPU of their backend. A native
build is compiled for this machine only, which is usually a little faster and never portable:

```sh
alkahest engines install llama-cpp --native                       # cuda-native on a CUDA host, else cpu-native
alkahest engines install llama-cpp --variant cuda-native --from-source
alkahest engines install llama-cpp --variant cuda-native --cuda-arch 89      # an RTX 40xx
alkahest engines install llama-cpp --variant cuda-native --cuda-arch "86;89" # several GPUs
alkahest engines install llama-cpp --native --dry-run             # print the recipe and cmake flags only
```

`cuda-native` uses the flags of the other llama.cpp source builds plus `-DGGML_CUDA=ON
-DCMAKE_CUDA_ARCHITECTURES=native`, so nvcc compiles for the GPUs it finds. `--cuda-arch`
replaces `native` with an explicit list (useful when the build machine has no GPU, or to cover
several cards); it works with any CUDA source build and is refused for other variants. Native
variants are never picked automatically; once installed, a native build of a backend is
preferred over the portable build of the same backend.

## Bonsai and the PrismML fork

Bonsai models use ternary quantisations that mainline llama.cpp does not read. Pull such a model
and Alkahest selects `prism-llama-cpp`, a pinned build of the PrismML fork
(`prism-b10777-e3de715`):

```sh
alkahest engines install prism-llama-cpp
alkahest pull hf.co/<org>/<bonsai-repository>:PQ2_0
alkahest run <that model> "Hello"
```

A newer fork build is used when the tested one is not installed; pin it strictly with
`engine=prism-llama-cpp@<version>`.

## LookAtMyQuant packs

[LookAtMyQuant](https://github.com/ShinMegamiBoson/lookatmyquant) publishes trellis-quantised
models (Qwen4-35B-A3B and others) as folders that only its own runtime, `lamq` (Python, MIT),
loads. Alkahest pulls such a repository whole and runs it on the `lamq` engine:

```sh
alkahest engines install lamq     # about 6 GB: PyTorch and its CUDA runtime, or MLX on a Mac
alkahest pull hf.co/shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-11.4GB
alkahest run hf.co/shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-11.4GB:lamq
```

- The pull also fetches the pack's companions (its MTP drafter, an n-gram table kept in another
  repository) into the same model, so the engine never downloads anything itself.
- `draft=false` turns the MTP drafter off, `draft_max` sets the tokens it proposes per step,
  `kv_cache_type_k` selects the K/V cache (`bf16`, `q8_0`, `q4_0`, `host_q8`), and
  `extra_args` passes anything else (`--router-mode fast` on split packs).
- The first start of a pack takes about a minute (warm-up and kernel compilation).
- Whole packs keep their weights in VRAM; split packs (`*-split`, for PCs with little memory)
  keep part of the experts on disk and read them per token.

## Strata: MoE models that do not fit in VRAM

[Strata](https://github.com/Niko1221/Strata) (`strata-inkling`, MIT) serves Inkling 2
mixture-of-experts models with the experts split between VRAM and RAM by the engine itself. It
pays off when most of a model's experts cannot stay on the GPU. Measured with Inkling 2 Mini
UD-Q4_K_XL (17.6 GB) on a 20 GiB RTX 4000 Ada, generation in tokens/s:

| VRAM used | llama.cpp `--fit` | Strata |
|---|---|---|
| about 15 GB | **35.1** | 33.2 |
| about 10 to 12 GB | 9.5 | **29.0** (and 4x the prompt speed) |
| the whole model fits | **42.9** (50.1 with the DSpark drafter) | 36.0 |

So keep llama.cpp when the model fits or nearly fits, and use Strata on smaller cards. Strata is
never chosen automatically; a model opts in:

```sh
alkahest engines install strata                                # cuda12.9, cuda13.0 or metal
alkahest pull alkahest/unsloth/inkling-2-mini:ud-q4_k_xl-strata # same file as ud-q4_k_xl
alkahest run alkahest/unsloth/inkling-2-mini:ud-q4_k_xl-strata "Hello"
# or, for a model you already have:
alkahest config model <m> set engine=strata
```

The Linux packages bundle cuBLAS and cudart (driver 575.51 or newer for `cuda12.9`, 580.65 for
`cuda13.0`) and use the system's `libgomp` (the GCC runtime, present on any glibc distribution
with GCC); Alkahest does not install the GPL-licensed copy the package ships.

How it runs: Alkahest starts its own bridge (`alkahest __strata-bridge`), which starts
`strata-inkling`, renders and tokenizes prompts and answers in llama-server's dialect, so the
OpenAI, Anthropic and Ollama endpoints work unchanged. On the first load of a model the engine
exports its tokenizer into `<cache dir>/strata/tokenizers/<weights digest>/` (a few seconds).
Loading the weights and filling the expert tiers can take minutes; the load timeout is 15
minutes.

Memory: Alkahest grants the model its usual share of the free VRAM and passes
`--vram-experts-gb` so that the non-expert weights, the expert cap and Strata's runtime fit in
it (the rest of the experts stay in RAM), plus `--vram-reserve-mib` so its K/V cache does not
grow past that share. The context defaults to 131072 tokens; the K/V cache beyond what fits on
the GPU lives in host RAM. The `moe_cache` setting (MiB) sets the expert cap by hand.

Drafter: the Strata variant ships the DSpark drafter in the older layout that Strata 0.1.73
reads (`dspark-Inkling-2-Mini-Q8_0_Old.gguf`, 0.4 GB), passed as `--dspark`.

- With `draft` unset, the engine uses it only when the whole model fits with it.
- `alkahest config model <m> set draft=on` forces it while experts spill to RAM. It costs
  1.3 GB of VRAM, taken from the expert cap, and gained 5 to 15% on a 20 GiB card (more on
  code than on prose).
- `draft=off` turns it off.

RAM: Strata keeps every expert in pinned host memory, whatever the cap, so the model needs RAM
for all its weights plus the host K/V cache. That is about 21 GB for Inkling 2 Mini
UD-Q4_K_XL at the default context, and `alkahest ps` shows it as the CPU share. Pinned memory
cannot be swapped out.

What works: chat, reasoning (`reasoning_effort`, thinking on or off), tool calls, streaming,
`stop` strings, token counting. Not yet: images (vision), parallel requests (one request at a
time, others queue), raw completion (`/v1/completions`, Ollama `raw`), embeddings, log
probabilities and therefore the decision API.

## Pins and upgrades

Recipes pin one upstream release with the SHA-256 of every archive; nothing is installed unless
the digest matches. A weekly workflow reports newer upstream releases. Installing a newer
version leaves older ones in place, so models can keep the version their settings pin.

## Catalogs: recipes without a new release

Besides the recipes compiled into the binary, Alkahest reads engine recipes and model entries
from **catalogs**: folders of TOML in git repositories. Out of the box there is one, `official`,
the `catalog/` folder of `github.com/digiogithub/alchemai-alkahest` at `main`.

```sh
alkahest catalog ls                       # catalogs, commit, age, entry counts, problems
alkahest catalog sync [<name>]            # fetch now
alkahest catalog add acme https://git.example.org/acme/catalog --ref stable [--subdir .] [--pin <commit>]
alkahest catalog rm acme [--delete-token]  # removes the source and its snapshot
alkahest catalog disable acme             # keeps it configured, contributes nothing
alkahest catalog enable acme
alkahest catalog edit acme --ref v2 [--subdir .] [--pin <commit> | --unpin] [--refresh-interval 6h]
alkahest catalog token set acme           # reads the token from a hidden prompt or stdin
alkahest catalog token clear acme
```

`official` cannot be removed: `catalog rm official` disables it. The desktop app and remote
tools do the same through the admin API (`/alkahest/v1/catalogs`, see the API reference).

- **Layers.** Lowest first: built-in recipes, then the catalogs in configured order (a catalog
  added later overrides earlier ones), then `recipes/` next to the binary, then
  `<data dir>/recipes/`. The same engine, version and variant in a higher layer wins.
  `engines ls` (column `origin`) and `engines info` (`from ...`) show where each entry comes from,
  for example `catalog official@c1c1877bc8fb`.
- **Snapshots.** Each catalog is stored under `<data dir>/catalogs/<name>/` with the commit it
  came from. A new snapshot replaces the old one only when every file validates; otherwise the
  last good snapshot stays in use and the error appears once on the next command and in
  `catalog ls`. Unknown keys from a newer catalog format are ignored with a warning.
- **Refresh.** `serve` and `engines` refresh a catalog older than its `refresh_interval`
  (default `24h`) in the background and never wait for the network. A catalog that was never
  fetched is fetched once in the foreground (at most 10 s); offline, the built-in recipes are
  used and one notice says so. After a failed sync the next attempt comes 15 minutes later
  (or at the refresh interval, if shorter). `ALKAHEST_CATALOG_AUTO_SYNC=0` turns automatic
  refresh off; `pin = "<commit>"` freezes a catalog.
- **Limits.** `[catalog_limits]` bounds a sync: `max_snapshot_bytes` (16 MiB),
  `max_file_bytes` (1 MiB) and `max_archive_bytes` (256 MiB, the commit archive of the
  fallback transport; its decompressed stream is bounded to four times that).
- **Transport.** No `git` is needed: the ref is resolved over git smart HTTP, then only the
  changed files of that commit are downloaded (HTTPS, system proxy settings honoured). GitHub,
  GitLab and Gitea/Forgejo work as is; other hosts need `raw_url` and `archive_url` templates
  in the `[[catalogs]]` entry. A `file://` URL reads a plain directory (air-gapped installs).
- **Private catalogs.** Store the token with `alkahest catalog token set <name>` (it goes to
  the OS keyring, service `alkahest`, user `catalog:<name>`; never pass it as an argument) or
  set `ALKAHEST_CATALOG_TOKEN_<NAME>` (name upper-cased, `-` and `.` as
  `_`). It is looked up only after the host refuses anonymous access (401/403), sent only to
  the repository's own host, and never written to configuration, snapshots or logs.
- **Safety.** A sync only downloads and parses TOML. It never runs anything and never
  downloads an engine or a model; that happens on `engines install` or `pull`, verified against
  the sha256 the catalog pins.

## Fork engines

A fork engine is a build of an engine from another repository (a llama.cpp fork with a
TurboQuant KV cache, multi-token prediction, new kernels) that runs **next to** the mainline
engine instead of replacing it. A fork:

- is defined by a recipe whose `id` is new and whose `base` names the built-in engine family it
  behaves like (`llama-cpp` for anything that is a `llama-server`): same command line, same
  HTTP API, same Alkahest adapter;
- installs under its own id, `<data dir>/engines/<id>/<version>-<variant>/`, and shows up in
  `engines ls`, `engines info`, `engines install`, `engines rm`, the admin API and the desktop
  Engines view;
- has its own `engines.overrides.<id>` (it does not inherit the family's);
- is never found on `PATH` (its `llama-server` would be indistinguishable from mainline's);
- is **never chosen automatically**. A model runs on it only when its `engine` setting names it.

A recipe skeleton, for `<data dir>/recipes/llama-cpp-myfork.toml` or a catalog's
`engines/llama-cpp-myfork.toml` (a fork id may not reuse a built-in id or alias):

```toml
id = "llama-cpp-myfork"
base = "llama-cpp"                 # the family whose adapter runs it
version = "f1a2b3c"                # pin a tag or commit
description = "llama.cpp fork with <feature>"
license = "MIT"
homepage = "https://github.com/<owner>/<fork>"
executable = "llama-server"

[variants."cpu"]
accelerator = "cpu"
[variants."cpu".source]
git = "https://github.com/<owner>/<fork>.git"
rev = "f1a2b3c"
cmake_flags = ["-DBUILD_SHARED_LIBS=ON", "-DLLAMA_CURL=OFF", "-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON", "-DCMAKE_INSTALL_RPATH=$ORIGIN"]
targets = ["llama-server"]

[variants."cuda-native"]
accelerator = "cuda"
native = true
[variants."cuda-native".source]
git = "https://github.com/<owner>/<fork>.git"
rev = "f1a2b3c"
cmake_flags = ["-DBUILD_SHARED_LIBS=ON", "-DLLAMA_CURL=OFF", "-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON", "-DCMAKE_INSTALL_RPATH=$ORIGIN", "-DGGML_CUDA=ON", "-DCMAKE_CUDA_ARCHITECTURES=native"]
targets = ["llama-server"]
```

Prebuilt archives (`[[variants.<v>.assets]]` with `sha256`) work exactly as for the built-in
recipes. A recipe whose `id` is unknown and has no `base`, or whose `base` is not a built-in
engine, is rejected with the reason (`engines ls` prints it as a warning).

Install it and opt a model in:

```sh
alkahest engines install llama-cpp-myfork --native            # or --variant cpu --from-source
alkahest config model qwen3:8b set engine=llama-cpp-myfork    # or engine=llama-cpp-myfork@f1a2b3c
alkahest config model qwen3:8b set "extra_args=--cache-type-k turbo3 --cache-type-v turbo3"
alkahest show qwen3:8b                                        # engine and engine args
```

Fork-only flags (new KV cache types, speculative decoding switches) go in the model's
`extra_args` or in `engines.overrides.<fork id>.extra_args`. A model that names a fork which is
not installed fails with `alkahest engines install <fork id>`; with
`engines.auto_install = true` the server installs it on first use (a source-only fork then
compiles, which takes minutes). A fork that is installed keeps working when its recipe is
removed: the install records its family.

### Benchmarking a fork against mainline

Compare like with like: the same GGUF file, the same context length (`num_ctx`), the same
`gpu_layers`, flash attention setting, batch size and number of slots, `temperature=0` and a
fixed `seed`, and nothing else using the GPU. Measure:

| Metric | How |
|---|---|
| prompt processing (t/s) | `llama-bench -p 512` or `timings.prompt_per_second` of a `/completion` response |
| decode (t/s) | `llama-bench -n 128` or `timings.predicted_per_second` |
| time to first token | streaming request, time until the first chunk; same prompt, warm model |
| peak VRAM | `nvidia-smi --query-gpu=memory.used --format=csv -lms 200` during the run, or `alkahest ps` |

Prebuilt llama.cpp archives include `llama-bench` next to `llama-server`; a source build only
compiles the recipe's `targets`, so add `"llama-bench"` there (or build it from the same
checkout). Run it from each install directory (`<data dir>/engines/<id>/<version>-<variant>/`)
with identical arguments, for example
`./llama-bench -m model.gguf -p 512 -n 128 -ngl 999 -fa 1 -r 5`. To measure through Alkahest,
create a copy of the model (`alkahest cp qwen3:8b qwen3-fork`), set `engine=` on the copy only,
and send the same request several times to each name, discarding the first (load) run. Report
the median of at least five runs and the build versions (`alkahest engines ls`).

## Overriding an engine binary

Point a model family at your own build in the configuration file:

```toml
[engines.overrides.llama-cpp]
path = "/opt/llama.cpp/build/bin/llama-server"
extra_args = ["--no-mmap"]
```

`extra_args` are appended to the command line whenever that engine starts. A model's own
`extra_args` (`alkahest config model <m> set "extra_args=..."`) come after them, so for flags
whose last value wins the model's setting overrides the engine-wide one. The flags Alkahest
manages (`--host`, `--port`, `-m`, `--model`, `--api-key`, `--api-key-file`) cannot be set per
model.

## Engine logs

Each engine process writes its own log file under the log directory. `GET
/alkahest/v1/logs/engines` and the desktop app's Running view show them.
