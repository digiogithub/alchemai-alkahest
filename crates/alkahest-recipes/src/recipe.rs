//! The recipe data model, its TOML format and variant selection (ALK-SP-0003.R3, R4).
//!
//! A recipe file names one engine at one pinned version and lists its variants, one table per
//! accelerator build:
//!
//! ```toml
//! id = "llama-cpp"
//! version = "b11669"
//! executable = "llama-server"
//!
//! [variants.cpu]
//! accelerator = "cpu"
//! [[variants.cpu.assets]]
//! os = "linux"
//! arch = "x86_64"
//! url = "https://example.org/llama-b11669-bin-ubuntu-x64.tar.gz"
//! sha256 = "..."
//! format = "tar.gz"
//! strip_components = 1
//! exclude = ["libgomp.so.1"]  # optional: bundled files not to install
//!
//! [variants."cuda12.4"]
//! accelerator = "cuda"
//! cuda = "12.4"            # the CUDA runtime the build needs
//! # ... assets, or a `[variants."cuda12.4".source]` table to build from source, or a
//! # `[variants."cuda12.4".venv]` table (`packages = ["vllm==0.11.0"]`) for Python engines
//! ```
//!
//! [`parse_recipes`] turns a file into one flat [`Recipe`] per variant, which is the unit that
//! is installed, listed and selected.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use alkahest_sysinfo::{Accelerator, SystemInfo};
use serde::{Deserialize, Serialize};

use crate::error::{RecipeError, Result};

/// Archive container of an [`Asset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ArchiveFormat {
    /// Gzip-compressed tar.
    #[serde(rename = "tar.gz")]
    TarGz,
    /// Zip.
    #[serde(rename = "zip")]
    Zip,
    /// A single file copied as is into the destination directory (a dependency such as a
    /// Vulkan loader DLL). Valid for dependencies only, never for engine assets.
    #[serde(rename = "file")]
    File,
}

/// The kind of compute backend a variant is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum AcceleratorKind {
    /// CPU only; runs everywhere.
    Cpu,
    /// NVIDIA CUDA; needs a driver that supports the variant's CUDA version.
    Cuda,
    /// AMD ROCm / HIP.
    Rocm,
    /// Vulkan.
    Vulkan,
    /// Apple Metal.
    Metal,
    /// Intel SYCL (oneAPI). Never picked automatically: it is installed on request only.
    Sycl,
}

impl AcceleratorKind {
    /// Whether the detected `accelerator` can run a variant of this kind (CUDA version aside).
    fn matches(self, accelerator: &Accelerator) -> bool {
        matches!(
            (self, accelerator),
            (Self::Cpu, Accelerator::Cpu)
                | (Self::Cuda, Accelerator::Cuda { .. })
                | (Self::Rocm, Accelerator::Rocm)
                | (Self::Vulkan, Accelerator::Vulkan)
                | (Self::Metal, Accelerator::Metal)
        )
    }
}

/// The platform an engine runs on, in `std::env::consts` spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    /// `linux`, `macos` or `windows`.
    pub os: String,
    /// `x86_64` or `aarch64`.
    pub arch: String,
}

impl Host {
    /// The platform this process runs on.
    pub fn current() -> Self {
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
        }
    }

    /// An explicit platform (tests, cross-installs).
    pub fn new(os: impl Into<String>, arch: impl Into<String>) -> Self {
        Self {
            os: os.into(),
            arch: arch.into(),
        }
    }
}

/// One downloadable archive of a variant, for one platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    /// Operating system (`linux`, `macos`, `windows`).
    pub os: String,
    /// CPU architecture (`x86_64`, `aarch64`).
    pub arch: String,
    /// HTTPS download URL.
    pub url: String,
    /// Lower-case hex SHA-256 of the archive. Absent only together with `tofu = true`.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Trust on first use: the digest is not known yet, so the download is accepted unverified
    /// and the digest it hashes to is recorded in the install marker. Every use is a recipe
    /// debt to be replaced by a pinned `sha256`.
    #[serde(default)]
    pub tofu: bool,
    /// Archive size in bytes, when known (checked during the download).
    #[serde(default)]
    pub size: Option<u64>,
    /// Container format.
    pub format: ArchiveFormat,
    /// Leading path components to drop from every entry (release archives wrap everything in
    /// one directory).
    #[serde(default)]
    pub strip_components: usize,
    /// Files of the archive (paths after `strip_components`) that are not installed: removed
    /// right after unpacking. For bundled libraries Alkahest must not redistribute, such as the
    /// GPL `libgomp.so.1` in Strata's Linux packages, which the system copy replaces (ADR 0009).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

/// An extra archive unpacked into the same install directory as the engine archive: the CUDA
/// runtime libraries that upstream publishes separately (`cudart-llama-*`), for instance.
///
/// Companions are large (150 to 600 MB) and optional: they are only installed on request
/// (`alkahest engines install --with-runtime`), so a host with a system-wide CUDA runtime does
/// not pay for a second copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Companion {
    /// Short label (`cuda-runtime`), recorded in the install marker.
    pub name: String,
    /// Operating system (`linux`, `macos`, `windows`).
    pub os: String,
    /// CPU architecture (`x86_64`, `aarch64`).
    pub arch: String,
    /// HTTPS download URL.
    pub url: String,
    /// Lower-case hex SHA-256 of the archive (a companion is never trust-on-first-use).
    pub sha256: String,
    /// Archive size in bytes, when known.
    #[serde(default)]
    pub size: Option<u64>,
    /// Container format.
    pub format: ArchiveFormat,
    /// Leading path components to drop from every entry.
    #[serde(default)]
    pub strip_components: usize,
}

impl Companion {
    /// The companion read as an optional [`Dependency`] unpacked at the engine root
    /// (ALK-SP-0011.R5: `companions` keep parsing and mean optional dependencies).
    pub fn as_dependency(&self) -> Dependency {
        Dependency {
            id: self.name.clone(),
            os: self.os.clone(),
            arch: self.arch.clone(),
            url: self.url.clone(),
            sha256: self.sha256.clone(),
            size: self.size,
            format: self.format,
            strip_components: self.strip_components,
            dest: default_dest(),
            optional: true,
        }
    }

    /// The companion as a plain [`Asset`], which is how it is downloaded and unpacked.
    pub fn as_asset(&self) -> Asset {
        Asset {
            os: self.os.clone(),
            arch: self.arch.clone(),
            url: self.url.clone(),
            sha256: Some(self.sha256.clone()),
            tofu: false,
            size: self.size,
            format: self.format,
            strip_components: self.strip_components,
            exclude: Vec::new(),
        }
    }
}

/// Where a recipe comes from, which decides how strict validation is (ALK-SP-0011.R4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum RecipeOrigin {
    /// Built-in, next to the binary or in the user's recipe directory: trust-on-first-use
    /// assets are allowed.
    #[default]
    Local,
    /// A recipe synced from a git catalog: every asset and dependency needs a pinned `sha256`
    /// and `tofu = true` is refused; a `source.rev` that looks like a branch produces a warning.
    GitCatalog,
}

/// An extra download a variant needs on some platforms (ALK-SP-0011.R5): a runtime library
/// set (CUDA, ROCm, oneAPI) or a single loader DLL, unpacked below the engine directory.
///
/// Required dependencies are installed with the engine; optional ones only on request
/// (`--with <id>`, or `--with-runtime` for the `cuda-*` ones).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// Identifier, unique within the variant (`vulkan-loader`, `cuda-runtime`).
    pub id: String,
    /// Operating system (`linux`, `macos`, `windows`).
    pub os: String,
    /// CPU architecture (`x86_64`, `aarch64`).
    pub arch: String,
    /// HTTPS download URL.
    pub url: String,
    /// Lower-case hex SHA-256 of the download (mandatory: a dependency is never trust-on-first-use).
    pub sha256: String,
    /// Download size in bytes, when known.
    #[serde(default)]
    pub size: Option<u64>,
    /// Container format (`tar.gz`, `zip` or `file`).
    pub format: ArchiveFormat,
    /// Leading path components to drop from every archive entry.
    #[serde(default)]
    pub strip_components: usize,
    /// Directory inside the engine install directory the dependency is unpacked into; never
    /// absolute and never containing `..`.
    #[serde(default = "default_dest")]
    pub dest: String,
    /// Installed only on request.
    #[serde(default)]
    pub optional: bool,
}

fn default_dest() -> String {
    ".".into()
}

impl Dependency {
    /// The download as a plain [`Asset`], which is how it is fetched and unpacked.
    pub fn as_asset(&self) -> Asset {
        Asset {
            os: self.os.clone(),
            arch: self.arch.clone(),
            url: self.url.clone(),
            sha256: Some(self.sha256.clone()),
            tofu: false,
            size: self.size,
            format: self.format,
            strip_components: self.strip_components,
            exclude: Vec::new(),
        }
    }
}

/// How to build a variant from source (`alkahest engines install --from-source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBuild {
    /// Git repository URL.
    pub git: String,
    /// Commit, tag or branch to build; a commit id or tag keeps the build reproducible.
    pub rev: String,
    /// Fetch the repository's submodules at their pinned commits (stable-diffusion.cpp vendors
    /// ggml that way).
    #[serde(default)]
    pub submodules: bool,
    /// Arguments passed to the CMake configure step (`-DGGML_CUDA=ON`).
    #[serde(default)]
    pub cmake_flags: Vec<String>,
    /// CMake targets to build; the whole project when empty.
    #[serde(default)]
    pub targets: Vec<String>,
    /// Programs that must be on `PATH` before the build starts.
    #[serde(default = "default_tools")]
    pub tools: Vec<String>,
    /// Directory holding the produced executable and libraries, relative to the checkout.
    #[serde(default = "default_bin_dir")]
    pub bin_dir: String,
}

/// The CMake option that names the CUDA GPU architectures to compile for.
const CUDA_ARCH_FLAG: &str = "-DCMAKE_CUDA_ARCHITECTURES=";

impl SourceBuild {
    /// Whether the build enables a CUDA backend (`-DGGML_CUDA=ON`).
    pub fn builds_cuda(&self) -> bool {
        self.cmake_flags
            .iter()
            .any(|f| f.eq_ignore_ascii_case("-DGGML_CUDA=ON"))
    }

    /// The build with its CUDA architectures set to `archs` (`alkahest engines install
    /// --cuda-arch 89`): an existing `-DCMAKE_CUDA_ARCHITECTURES=...` (the `native` of the
    /// `cuda-native` variant) is replaced, otherwise the flag is appended.
    ///
    /// `archs` is a list separated by `;` or `,` of CMake architecture values (`89`, `86;89`,
    /// `90a`, `89-real`, `native`, `all`). Fails when the build does not enable CUDA or a value
    /// is not an architecture.
    pub fn with_cuda_architectures(&self, archs: &str) -> std::result::Result<Self, String> {
        if !self.builds_cuda() {
            return Err(
                "--cuda-arch applies to CUDA source builds only (this variant does not set \
                 -DGGML_CUDA=ON)"
                    .into(),
            );
        }
        let list: Vec<&str> = archs
            .split([';', ','])
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        let valid = |a: &str| {
            a.starts_with(|c: char| c.is_ascii_alphanumeric())
                && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        if list.is_empty() || !list.iter().all(|a| valid(a)) {
            return Err(format!(
                "--cuda-arch `{archs}` is not a list of CUDA architectures (for example `89` or \
                 `86;89`)"
            ));
        }
        let flag = format!("{CUDA_ARCH_FLAG}{}", list.join(";"));
        let mut out = self.clone();
        match out
            .cmake_flags
            .iter_mut()
            .find(|f| f.starts_with(CUDA_ARCH_FLAG))
        {
            Some(existing) => *existing = flag,
            None => out.cmake_flags.push(flag),
        }
        Ok(out)
    }
}

/// How to build a variant from a Cargo workspace (`cargo build --release --locked -p <package>`),
/// for engines written in Rust that publish no binaries (ALK-US-0139).
///
/// The checkout is fetched exactly like a [`SourceBuild`] (`git fetch --depth 1 <rev>`), so the
/// same pinning rules apply. The produced `target/release/<bin>` is copied into the install
/// directory root and the checkout is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CargoBuild {
    /// Git repository URL.
    pub git: String,
    /// Commit, tag or branch to build; a commit id or tag keeps the build reproducible.
    pub rev: String,
    /// Workspace package to build (`-p`).
    pub package: String,
    /// Cargo features to enable (`--features a,b`); none when empty.
    #[serde(default)]
    pub features: Vec<String>,
    /// Name of the produced binary; the package name when absent.
    #[serde(default)]
    pub bin: Option<String>,
    /// Programs that must be on `PATH` before the build starts.
    #[serde(default = "default_cargo_tools")]
    pub tools: Vec<String>,
}

impl CargoBuild {
    /// Name of the produced binary (without `.exe`): `bin`, or the package name.
    pub fn bin_name(&self) -> &str {
        self.bin.as_deref().unwrap_or(&self.package)
    }
}

fn default_cargo_tools() -> Vec<String> {
    vec!["git".into(), "cargo".into()]
}

fn default_tools() -> Vec<String> {
    vec!["git".into(), "cmake".into(), "ninja".into()]
}

fn default_bin_dir() -> String {
    "build/bin".into()
}

/// How to install a Python engine into a virtual environment (`pip install vllm==0.11.0`).
///
/// The environment lives in the install directory itself (virtual environments are not
/// relocatable, so it is never built elsewhere and moved). `uv` is used when it is on `PATH`,
/// otherwise `python3 -m venv` plus `pip`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenvBuild {
    /// Python version or interpreter request handed to `uv venv --python` (`3.12`). Ignored by
    /// the `python3 -m venv` fallback, which uses whatever `python3` is.
    #[serde(default)]
    pub python: Option<String>,
    /// Requirements to install; every one must be pinned with `==`.
    pub packages: Vec<String>,
    /// Replaces the default package index (https).
    #[serde(default)]
    pub index_url: Option<String>,
    /// Additional package indexes (https), searched next to the default one.
    #[serde(default)]
    pub extra_index_urls: Vec<String>,
    /// Operating systems the environment can be created on; any when empty.
    #[serde(default)]
    pub os: Vec<String>,
    /// CPU architectures the environment can be created on; any when empty.
    #[serde(default)]
    pub arch: Vec<String>,
}

impl VenvBuild {
    /// Whether the environment can be created on `host`.
    pub fn supports(&self, host: &Host) -> bool {
        (self.os.is_empty() || self.os.contains(&host.os))
            && (self.arch.is_empty() || self.arch.contains(&host.arch))
    }
}

/// One recipe variant as written in the file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VariantDef {
    accelerator: AcceleratorKind,
    #[serde(default)]
    cuda: Option<String>,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    assets: Vec<Asset>,
    #[serde(default)]
    companions: Vec<Companion>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
    #[serde(default)]
    native: bool,
    #[serde(default)]
    source: Option<SourceBuild>,
    #[serde(default)]
    venv: Option<VenvBuild>,
    #[serde(default)]
    cargo: Option<CargoBuild>,
}

/// A recipe file as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeFile {
    id: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    executable: String,
    #[serde(default)]
    library_dirs: Vec<String>,
    #[serde(default)]
    variants: BTreeMap<String, VariantDef>,
}

/// One engine variant at one pinned version: what to install and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recipe {
    /// Engine id used on the command line and in configuration (`llama-cpp`).
    pub id: String,
    /// For a fork engine (ALK-US-0132), the built-in engine family whose adapter runs it
    /// (`llama-cpp`): the fork speaks that family's command line and HTTP dialect but installs
    /// under its own id and is used only by models whose `engine` setting names it. `None` for
    /// the built-in engines themselves.
    pub base: Option<String>,
    /// Variant name (`cpu`, `cuda12.4`, `vulkan`, ...); part of the install directory name.
    pub variant: String,
    /// Backend the variant is built for.
    pub accelerator: AcceleratorKind,
    /// For CUDA variants, the CUDA version the build needs `(major, minor)`.
    pub cuda: Option<(u32, u32)>,
    /// One-line description for `engines ls`.
    pub description: String,
    /// SPDX licence of the engine.
    pub license: Option<String>,
    /// Project home page.
    pub homepage: Option<String>,
    /// Free text about runtime requirements of this variant (for example an external CUDA
    /// runtime), shown by `engines info`.
    pub notes: String,
    /// Pinned upstream version (`b11669`).
    pub tag: String,
    /// Path of the server executable inside the unpacked tree, without `.exe`.
    pub executable: String,
    /// Directories, relative to the install directory, that hold the engine's shared libraries
    /// when they are not next to the executable.
    pub library_dirs: Vec<String>,
    /// Prebuilt archives per platform (may be empty when the variant is source-only).
    pub assets: Vec<Asset>,
    /// Optional extra archives unpacked into the same directory (the CUDA runtime). Read as
    /// optional dependencies; see [`Recipe::dependencies_for`].
    pub companions: Vec<Companion>,
    /// Downloads the variant needs besides its archive (ALK-SP-0011.R5).
    pub dependencies: Vec<Dependency>,
    /// Source-only variant compiled for this machine (the host CPU, or the local CUDA GPU
    /// architecture for a `cuda` native variant); never selected automatically and installed
    /// only by `engines install <id> --native` or an explicit `--variant` (ALK-SP-0011.R6).
    pub native: bool,
    /// Source build steps, when the variant can be built locally.
    pub source: Option<SourceBuild>,
    /// Python virtual environment steps, for engines distributed as Python packages (vLLM).
    pub venv: Option<VenvBuild>,
    /// Cargo build steps, for Rust engines built from a git checkout (ptts-openai-server).
    pub cargo: Option<CargoBuild>,
}

/// The result of [`parse_recipes_with`]: the recipes plus non-fatal findings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRecipes {
    /// One recipe per variant.
    pub recipes: Vec<Recipe>,
    /// Findings that do not reject the file (a `source.rev` that looks like a branch).
    pub warnings: Vec<String>,
}

/// Parses a recipe file into one [`Recipe`] per variant, validating every rule of the format
/// for locally supplied recipes ([`RecipeOrigin::Local`]).
pub fn parse_recipes(text: &str) -> Result<Vec<Recipe>> {
    parse_recipes_with(text, RecipeOrigin::Local).map(|p| p.recipes)
}

/// Whether `rev` looks like a branch name rather than a commit id or a release tag. A pinned
/// ref is a hex commit id (7 to 64 digits) or contains a digit (`b11669`, `v1.2.3`); anything
/// else (`main`, `master`, `release/x`) moves under the recipe's feet. This is a heuristic: git
/// cannot tell a tag from a branch offline.
fn looks_like_branch(rev: &str) -> bool {
    let hex_id = (7..=64).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit());
    !(hex_id || rev.chars().any(|c| c.is_ascii_digit())) || rev.starts_with("refs/heads/")
}

/// Whether `p` is a non-empty relative path with no `..`, root or prefix component, so an
/// `exclude` entry can only name a file inside the install directory.
pub fn is_plain_relative(p: &str) -> bool {
    let path = std::path::Path::new(p);
    !p.is_empty()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Checks the repository URL and the pinned ref of a `source` or `cargo` table; the error
/// starts with the field name (`git must be ...`, `rev ... is not a valid ref`).
fn check_git_ref(git: &str, rev: &str) -> std::result::Result<(), String> {
    if !(git.starts_with("https://") || git.starts_with("ssh://")) {
        return Err("git must be an https:// or ssh:// URL".into());
    }
    if rev.is_empty()
        || rev.starts_with('-')
        || !rev
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
    {
        return Err(format!("rev `{rev}` is not a valid ref"));
    }
    Ok(())
}

/// Parses and validates a recipe file for the given `origin` (ALK-SP-0011.R4): a
/// [`RecipeOrigin::GitCatalog`] file additionally refuses `tofu` and unpinned assets, and
/// reports a branch-like `source.rev` as a warning.
pub fn parse_recipes_with(text: &str, origin: RecipeOrigin) -> Result<ParsedRecipes> {
    let mut warnings = Vec::new();
    let file: RecipeFile = toml::from_str(text)?;
    let id = file.id.clone();
    let bad = |reason: String| RecipeError::Invalid {
        id: id.clone(),
        reason,
    };
    let ident = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let Some(version) = file.version.clone().filter(|v| !v.trim().is_empty()) else {
        return Err(bad(
            "no pinned version: set `version = \"...\"` (a floating recipe is not reproducible)"
                .into(),
        ));
    };
    if !ident(&file.id) || !ident(&version) {
        return Err(bad(
            "id and version must be non-empty and use letters, digits, `-`, `_`, `.`".into(),
        ));
    }
    if file.executable.trim().is_empty() {
        return Err(bad("`executable` is empty".into()));
    }
    let base = check_base(&file.id, file.base.as_deref()).map_err(bad)?;
    for dir in &file.library_dirs {
        check_relative(dir).map_err(|r| bad(format!("library_dirs: {r}")))?;
    }
    check_relative(&file.executable).map_err(|r| bad(format!("executable: {r}")))?;
    if file.variants.is_empty() {
        return Err(bad("no variants".into()));
    }
    let mut out = Vec::new();
    for (name, v) in file.variants {
        if !ident(&name) {
            return Err(bad(format!(
                "variant name `{name}` must use letters, digits, `-`, `_`, `.`"
            )));
        }
        let vbad = |reason: String| bad(format!("variant `{name}`: {reason}"));
        let cuda = match (v.accelerator, v.cuda.as_deref()) {
            (AcceleratorKind::Cuda, Some(s)) => Some(
                parse_cuda_version(s)
                    .ok_or_else(|| vbad(format!("`cuda = \"{s}\"` is not `major.minor`")))?,
            ),
            // A native CUDA build compiles against whatever toolkit the machine has.
            (AcceleratorKind::Cuda, None) if v.native => None,
            (AcceleratorKind::Cuda, None) => {
                return Err(vbad("a cuda variant needs `cuda = \"12.4\"`".into()));
            }
            (_, Some(_)) => return Err(vbad("`cuda` is only valid for cuda variants".into())),
            (_, None) => None,
        };
        if v.native {
            if !v.assets.is_empty() || v.venv.is_some() || v.cargo.is_some() {
                return Err(vbad("a native variant is source-only".into()));
            }
            if v.source.is_none() {
                return Err(vbad("a native variant needs a `source` table".into()));
            }
        }
        if v.assets.is_empty() && v.source.is_none() && v.venv.is_none() && v.cargo.is_none() {
            return Err(vbad(
                "needs `assets`, a `source`, a `venv` or a `cargo` table".into(),
            ));
        }
        if v.cargo.is_some() && (v.source.is_some() || v.venv.is_some()) {
            return Err(vbad(
                "`cargo` cannot be combined with `source` or `venv`".into(),
            ));
        }
        if let Some(c) = &v.cargo {
            check_git_ref(&c.git, &c.rev).map_err(|r| vbad(format!("cargo: {r}")))?;
            if !ident(&c.package)
                || c.bin.as_deref().is_some_and(|b| !ident(b))
                || c.tools.iter().any(|t| !ident(t))
                || c.features.iter().any(|f| !ident(f))
            {
                return Err(vbad(
                    "cargo.package, cargo.bin, cargo.features and cargo.tools must be names".into(),
                ));
            }
            if origin == RecipeOrigin::GitCatalog && looks_like_branch(&c.rev) {
                warnings.push(format!(
                    "recipe `{}` variant `{name}`: cargo.rev `{}` looks like a branch; pin a \
                     commit id or a tag",
                    file.id, c.rev
                ));
            }
        }
        if let Some(venv) = &v.venv {
            check_venv(venv).map_err(|r| vbad(format!("venv: {r}")))?;
        }
        for a in &v.assets {
            let at = format!("asset for {}/{}", a.os, a.arch);
            if a.format == ArchiveFormat::File {
                return Err(vbad(format!(
                    "{at}: format `file` is only valid for dependencies"
                )));
            }
            if origin == RecipeOrigin::GitCatalog && (a.tofu || a.sha256.is_none()) {
                return Err(vbad(format!(
                    "{at}: sha256 required in git catalogs (tofu is local only)"
                )));
            }
            match (&a.sha256, a.tofu) {
                (Some(d), false) => {
                    let hex_ok = d.len() == 64
                        && d.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                    if !hex_ok {
                        return Err(vbad(format!(
                            "{at}: sha256 must be 64 lower-case hex digits"
                        )));
                    }
                }
                (None, true) => {}
                (None, false) => {
                    return Err(vbad(format!(
                        "{at}: no sha256 (set `tofu = true` to accept the first download unverified)"
                    )));
                }
                (Some(_), true) => {
                    return Err(vbad(format!("{at}: `tofu` and `sha256` are exclusive")));
                }
            }
            if !a.url.starts_with("https://") {
                return Err(vbad(format!("{at}: url must be https")));
            }
            if let Some(x) = a.exclude.iter().find(|x| !is_plain_relative(x)) {
                return Err(vbad(format!(
                    "{at}: exclude `{x}` must be a relative path inside the archive"
                )));
            }
        }
        for c in &v.companions {
            let at = format!("companion `{}` for {}/{}", c.name, c.os, c.arch);
            let hex_ok = c.sha256.len() == 64
                && c.sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !hex_ok {
                return Err(vbad(format!(
                    "{at}: sha256 must be 64 lower-case hex digits"
                )));
            }
            if !c.url.starts_with("https://") {
                return Err(vbad(format!("{at}: url must be https")));
            }
            if !ident(&c.name) {
                return Err(vbad(format!(
                    "{at}: name must use letters, digits, `-`, `_`, `.`"
                )));
            }
            if c.format == ArchiveFormat::File {
                return Err(vbad(format!(
                    "{at}: format `file` is only valid for dependencies"
                )));
            }
        }
        let mut seen_ids: Vec<&str> = Vec::new();
        for d in &v.dependencies {
            let at = format!("dependency `{}` for {}/{}", d.id, d.os, d.arch);
            if !ident(&d.id) {
                return Err(vbad(format!(
                    "{at}: id must use letters, digits, `-`, `_`, `.`"
                )));
            }
            if seen_ids.contains(&d.id.as_str()) {
                return Err(vbad(format!("{at}: id is not unique within the variant")));
            }
            seen_ids.push(&d.id);
            let hex_ok = d.sha256.len() == 64
                && d.sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !hex_ok {
                return Err(vbad(format!(
                    "{at}: sha256 is mandatory and must be 64 lower-case hex digits"
                )));
            }
            if !d.url.starts_with("https://") {
                return Err(vbad(format!("{at}: url must be https")));
            }
            check_relative(&d.dest).map_err(|r| vbad(format!("{at}: dest: {r}")))?;
        }
        if let Some(s) = &v.source {
            check_git_ref(&s.git, &s.rev).map_err(|r| vbad(format!("source.{r}")))?;
            if s.tools.iter().any(|t| !ident(t)) || s.targets.iter().any(|t| !ident(t)) {
                return Err(vbad("source.tools and source.targets must be names".into()));
            }
            check_relative(&s.bin_dir).map_err(|r| vbad(format!("source.bin_dir: {r}")))?;
            if origin == RecipeOrigin::GitCatalog && looks_like_branch(&s.rev) {
                warnings.push(format!(
                    "recipe `{}` variant `{name}`: source.rev `{}` looks like a branch; pin a \
                     commit id or a tag",
                    file.id, s.rev
                ));
            }
        }
        out.push(Recipe {
            id: file.id.clone(),
            base: base.clone(),
            variant: name,
            accelerator: v.accelerator,
            cuda,
            description: file.description.clone(),
            license: file.license.clone(),
            homepage: file.homepage.clone(),
            notes: v.notes,
            tag: version.clone(),
            executable: file.executable.clone(),
            library_dirs: file.library_dirs.clone(),
            assets: v.assets,
            companions: v.companions,
            dependencies: v.dependencies,
            native: v.native,
            source: v.source,
            venv: v.venv,
            cargo: v.cargo,
        });
    }
    Ok(ParsedRecipes {
        recipes: out,
        warnings,
    })
}

/// Checks the `base` of a recipe (ALK-US-0132) and returns it in canonical form.
///
/// A built-in id (`llama-cpp`) must not have a `base`; any other id is a fork engine, which
/// needs a `base` naming a built-in engine family and an id that does not shadow a built-in id
/// or alias.
fn check_base(id: &str, base: Option<&str>) -> std::result::Result<Option<String>, String> {
    let builtin = crate::family::builtin_engine_id(id);
    match (builtin, base) {
        (Some(canonical), None) if canonical == id => Ok(None),
        (Some(canonical), None) => Err(format!(
            "`{id}` is an alias of the built-in engine `{canonical}`; use the canonical id"
        )),
        (Some(canonical), Some(_)) => Err(format!(
            "`{id}` is the built-in engine `{canonical}` and cannot have a `base`; a fork needs \
             its own id (for example `{canonical}-myfork`)"
        )),
        (None, None) => Err(format!(
            "unknown engine id `{id}` and no `base`: a fork engine must name the built-in \
             engine family it runs as, for example `base = \"llama-cpp\"` (known: {})",
            crate::family::BUILTIN_ENGINE_IDS.join(", ")
        )),
        (None, Some(b)) => {
            crate::family::check_fork_id(id)?;
            match crate::family::builtin_engine_id(b) {
                Some(family) if family == b.trim() => Ok(Some(family.to_string())),
                Some(family) => Err(format!(
                    "base `{b}` is an alias; write the canonical id `{family}`"
                )),
                None => Err(format!(
                    "base `{b}` is not a built-in engine family (known: {})",
                    crate::family::BUILTIN_ENGINE_IDS.join(", ")
                )),
            }
        }
    }
}

/// Whether `p` is a PEP 508 direct reference to a git repository pinned to a full commit:
/// `name[extra,...] @ git+https://host/path@<40 hex>` (ALK-US-0164; projects that publish no
/// wheels). The commit pins the code as `==` pins a release; branches and tags, which move,
/// are refused.
fn is_pinned_git_requirement(p: &str) -> bool {
    let Some((name, url)) = p.split_once(" @ ") else {
        return false;
    };
    let name_ok = !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '[' | ']' | ','));
    let Some(rest) = url.strip_prefix("git+https://") else {
        return false;
    };
    let Some((repo, commit)) = rest.rsplit_once('@') else {
        return false;
    };
    let repo_ok = !repo.is_empty()
        && repo.contains('/')
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    let commit_ok =
        commit.len() == 40 && commit.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    name_ok && repo_ok && commit_ok
}

/// Validates a `venv` table: pinned requirements (`==`, or a git direct reference pinned to a
/// commit), https indexes, nothing that `pip` would read as an option.
fn check_venv(v: &VenvBuild) -> std::result::Result<(), String> {
    if v.packages.is_empty() {
        return Err("`packages` is empty".into());
    }
    for p in &v.packages {
        if is_pinned_git_requirement(p) {
            continue;
        }
        let ok_chars = p.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=' | '+' | '[' | ']' | ',')
        });
        if p.starts_with('-') || !ok_chars || !p.contains("==") {
            return Err(format!(
                "package `{p}` must be a requirement pinned with `==` (for example \
                 `vllm==0.11.0`) or `name @ git+https://host/repo@<40-hex commit>`"
            ));
        }
    }
    for url in v.index_url.iter().chain(&v.extra_index_urls) {
        if !url.starts_with("https://") {
            return Err(format!("index `{url}` must be an https URL"));
        }
    }
    if let Some(py) = &v.python
        && (py.is_empty()
            || py.starts_with('-')
            || !py
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
    {
        return Err(format!(
            "python `{py}` is not a version or interpreter name"
        ));
    }
    Ok(())
}

/// A relative path that stays inside its base directory, judged the same way on every host: a
/// recipe is data written on one platform and installed on another, and `Path::is_absolute`
/// alone would accept `/etc` on Windows and `C:\x` on Unix.
fn check_relative(p: &str) -> std::result::Result<(), String> {
    let path = Path::new(p);
    let escapes = path.is_absolute()
        || p.starts_with(['/', '\\'])
        || p.contains(':')
        || p.split(['/', '\\']).any(|c| c == "..")
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        });
    if escapes {
        Err(format!("`{p}` must be a relative path without `..`"))
    } else {
        Ok(())
    }
}

/// `"12.4"` or `"12"` to `(12, 4)` / `(12, 0)`.
pub(crate) fn parse_cuda_version(s: &str) -> Option<(u32, u32)> {
    let (maj, min) = s.split_once('.').unwrap_or((s, "0"));
    Some((maj.parse().ok()?, min.parse().ok()?))
}

/// Numeric part of a version tag. Dotted versions (`v1.9.5`, `0.11.0`) pack their first three
/// components as `major * 1_000_000 + minor * 1_000 + patch`, so `v1.10.0` sorts after
/// `v1.9.5`; other tags use the first run of digits (`b11669` is 11669,
/// `prism-b10777-e3de715` is 10777). Tags without digits sort first.
pub(crate) fn tag_number(tag: &str) -> u64 {
    let rest = tag.trim_start_matches(|c: char| !c.is_ascii_digit());
    let mut parts = rest.split('.');
    let num = |p: Option<&str>| -> Option<u64> {
        let digits: String = p?.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    let major = num(parts.next());
    if rest.contains('.')
        && let Some(major) = major
    {
        let minor = num(parts.next()).unwrap_or(0).min(999);
        let patch = num(parts.next()).unwrap_or(0).min(999);
        return major * 1_000_000 + minor * 1_000 + patch;
    }
    major.unwrap_or(0)
}

impl Recipe {
    /// The asset for `host`, if the recipe has one.
    pub fn asset_for(&self, host: &Host) -> Option<&Asset> {
        self.assets
            .iter()
            .find(|a| a.os == host.os && a.arch == host.arch)
    }

    /// The companion archives that apply to `host` (possibly none).
    pub fn companions_for(&self, host: &Host) -> Vec<&Companion> {
        self.companions
            .iter()
            .filter(|c| c.os == host.os && c.arch == host.arch)
            .collect()
    }

    /// Every dependency that applies to `host`: the variant's `dependencies` plus its
    /// `companions` read as optional dependencies (an explicit dependency wins on a clash).
    pub fn dependencies_for(&self, host: &Host) -> Vec<Dependency> {
        let mut out: Vec<Dependency> = self
            .dependencies
            .iter()
            .filter(|d| d.os == host.os && d.arch == host.arch)
            .cloned()
            .collect();
        for c in self.companions_for(host) {
            if !out.iter().any(|d| d.id == c.name) {
                out.push(c.as_dependency());
            }
        }
        out
    }

    /// The dependencies to install for `host`: every required one, plus the optional ones named
    /// in `with`, plus (with `with_runtime`) the optional ones whose id starts with `cuda-`.
    pub fn selected_dependencies(
        &self,
        host: &Host,
        with: &[String],
        with_runtime: bool,
    ) -> Vec<Dependency> {
        self.dependencies_for(host)
            .into_iter()
            .filter(|d| {
                !d.optional || with.contains(&d.id) || (with_runtime && d.id.starts_with("cuda-"))
            })
            .collect()
    }

    /// Whether installing on `host` has to build from source: no prebuilt archive exists but
    /// the recipe has build steps (whisper.cpp publishes no Linux binaries). Python
    /// environments are not source builds.
    pub fn needs_source_build(&self, host: &Host) -> bool {
        self.asset_for(host).is_none() && self.has_build_steps() && self.venv.is_none()
    }

    /// Whether the variant can be built locally: it has `source` (CMake) or `cargo` steps.
    pub fn has_build_steps(&self) -> bool {
        self.source.is_some() || self.cargo.is_some()
    }

    /// Whether this variant can be installed on `host`: a prebuilt asset exists, or it can be
    /// built from source.
    pub fn installable_on(&self, host: &Host) -> bool {
        self.asset_for(host).is_some()
            || self.has_build_steps()
            || self.venv.as_ref().is_some_and(|v| v.supports(host))
    }

    /// Directory name of this recipe's installation below `<engines_dir>/<id>/`.
    pub fn dir_name(&self) -> String {
        format!("{}-{}", self.tag, self.variant)
    }

    /// Where this recipe installs: `<engines_dir>/<id>/<tag>-<variant>`.
    pub fn install_dir(&self, engines_dir: &Path) -> PathBuf {
        engines_dir.join(&self.id).join(self.dir_name())
    }

    /// Relative path of the executable on `host` (`.exe` appended on Windows).
    pub fn executable_for(&self, host: &Host) -> PathBuf {
        if host.os == "windows" && !self.executable.ends_with(".exe") {
            PathBuf::from(format!("{}.exe", self.executable))
        } else {
            PathBuf::from(&self.executable)
        }
    }
}

/// Picks the best variant of one engine version for the detected hardware.
///
/// `variants` are the recipes of a single `(id, version)`. Accelerators are tried best first
/// (CUDA > Vulkan > CPU on NVIDIA, ROCm > Vulkan > CPU on AMD, Metal on Apple Silicon): the
/// first one with an installable variant on `host` wins. Among CUDA variants only those whose
/// CUDA version does not exceed what the driver supports qualify, and the newest of them is
/// chosen. SYCL variants are never picked. The CPU variant is the fallback.
pub fn select_variant<'a>(
    variants: &[&'a Recipe],
    system: &SystemInfo,
    host: &Host,
) -> Option<&'a Recipe> {
    select_for(variants, &system.accelerators(), host)
}

/// [`select_variant`] over an explicit accelerator list, best first. Native variants are never
/// picked here.
pub(crate) fn select_for<'a>(
    variants: &[&'a Recipe],
    accelerators: &[Accelerator],
    host: &Host,
) -> Option<&'a Recipe> {
    select_kind(variants, accelerators, host, false)
}

/// The native variant (ALK-SP-0011.R6) that matches the best accelerator of this machine, for
/// `alkahest engines install <id> --native`. `variants` are the recipes of one version.
pub fn select_native<'a>(
    variants: &[&'a Recipe],
    system: &SystemInfo,
    host: &Host,
) -> Option<&'a Recipe> {
    select_kind(variants, &system.accelerators(), host, true)
}

/// Shared picker: among variants whose `native` flag equals `native`, the first accelerator
/// (best first) with an installable variant wins.
fn select_kind<'a>(
    variants: &[&'a Recipe],
    accelerators: &[Accelerator],
    host: &Host,
    native: bool,
) -> Option<&'a Recipe> {
    for accel in accelerators {
        let best = variants
            .iter()
            .copied()
            .filter(|r| r.native == native)
            .filter(|r| r.accelerator.matches(accel) && r.installable_on(host))
            .filter(|r| match (accel, r.cuda) {
                (Accelerator::Cuda { major, minor }, Some(need)) => need <= (*major, *minor),
                _ => true,
            })
            .max_by_key(|r| r.cuda);
        if best.is_some() {
            return best;
        }
    }
    None
}

#[cfg(test)]
mod tag_number_tests {
    use super::tag_number;

    #[test]
    fn tags_sort_numerically() {
        assert_eq!(tag_number("b11669"), 11669);
        assert_eq!(tag_number("prism-b10777-e3de715"), 10777);
        assert!(tag_number("v1.10.0") > tag_number("v1.9.5"));
        assert!(tag_number("0.11.0") > tag_number("0.9.2"));
        assert_eq!(tag_number("v1.9.5"), 1_009_005);
        assert_eq!(tag_number("nightly"), 0);
    }
}
