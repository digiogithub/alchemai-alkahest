//! LookAtMyQuant packs (ALK-US-0164): Hugging Face repositories that hold one model as a
//! folder only the `lamq` runtime loads (`manifest.json`, per-layer packed safetensors, cold
//! expert blobs, n-gram tables, tokenizer files).
//!
//! A pack is pulled as a snapshot of its whole repository root at the pinned revision. The
//! companions its `manifest.json` names (an MTP drafter, an n-gram table kept in another
//! repository) are pulled into the same snapshot, under [`MTP_PREFIX`] and [`PLE_PREFIX`], so the
//! engine runs offline and never downloads anything behind the store's back.

use alkahest_pull::Transfer;
use alkahest_store::{HfRef, ModelConfig, ModelName, ModelOverlays};

use crate::pull::{HfPullError, HfPullOutcome};
use crate::safetensors::{Companion, Flavour, SnapshotFacts};
use crate::{HfClient, ModelInfo, RepoFile};

/// Tag of every LookAtMyQuant pull (`hf.co/<org>/<repo>:lamq`).
pub const TAG: &str = "lamq";

/// `manifest.json` formats the `lamq` engine adapter knows.
pub const FORMATS: [&str; 2] = ["qwen4-packed-1", "qwen4-packed-1-split"];

/// Snapshot directory of the MTP drafter companion.
pub const MTP_PREFIX: &str = "mtp";

/// Snapshot directory of an n-gram table kept in another repository.
pub const PLE_PREFIX: &str = "ple";

/// The MTP companion upstream uses for whole Qwen4 packs whose manifest names none
/// (`QWEN4_MTP_REPO` in `runtime_cuda/qwen4/codec.py` at upstream commit `42cd339`).
pub const QWEN4_MTP_REPO: &str = "shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-mtp";

/// Whether a repository listing is a LookAtMyQuant pack: `manifest.json` next to the first
/// packed layer. The manifest's format is checked once it is downloaded.
pub fn is_lamq_repo(files: &[RepoFile]) -> bool {
    let has = |p: &str| files.iter().any(|f| f.path == p);
    has("manifest.json") && has("layer_00_packed.safetensors")
}

/// Whether a repository file belongs in a pack snapshot: every file at the root except
/// dotfiles and the model card.
pub fn is_pack_file(path: &str) -> bool {
    !path.contains('/') && !path.starts_with('.') && !path.eq_ignore_ascii_case("README.md")
}

/// The pack files of a repository listing, sorted by path.
pub fn select_pack_files(files: &[RepoFile]) -> Vec<RepoFile> {
    let mut picked: Vec<RepoFile> = files
        .iter()
        .filter(|f| is_pack_file(&f.path))
        .cloned()
        .collect();
    picked.sort_by(|a, b| a.path.cmp(&b.path));
    picked
}

/// The `format` of a parsed `manifest.json` when Alkahest supports it.
pub fn supported_format(manifest: &serde_json::Value) -> Option<&'static str> {
    let format = manifest.get("format").and_then(serde_json::Value::as_str)?;
    FORMATS.into_iter().find(|f| *f == format)
}

/// A companion repository to pull into a pack snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionPlan {
    /// Repository id (`org/name`).
    pub repo: String,
    /// Snapshot directory it goes to.
    pub prefix: &'static str,
}

/// Whether `s` reads as a Hub repository id (`org/name`), not a path inside the pack.
fn is_repo_id(s: &str) -> bool {
    let mut parts = s.split('/');
    let ok = |p: Option<&str>| {
        p.is_some_and(|p| {
            !p.is_empty()
                && !p.starts_with('.')
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

/// The companions a pack needs, from its manifest and file listing:
///
/// - the MTP drafter named by `mtp_repo`, or upstream's default for a whole (not split)
///   `qwen4-packed-1` pack, which upstream drafts with when asked (`--mtp`). Split packs keep
///   memory to a minimum and are pulled without one unless their manifest names it;
/// - the n-gram table named by `ple_table_repo`, when the pack does not bundle its own.
pub fn companions_of(manifest: &serde_json::Value, files: &[RepoFile]) -> Vec<CompanionPlan> {
    let text = |k: &str| {
        manifest
            .get(k)
            .and_then(serde_json::Value::as_str)
            .filter(|s| is_repo_id(s))
    };
    let mut out = Vec::new();
    let mtp = text("mtp_repo").or_else(|| {
        (manifest.get("format").and_then(serde_json::Value::as_str) == Some("qwen4-packed-1"))
            .then_some(QWEN4_MTP_REPO)
    });
    if let Some(repo) = mtp {
        out.push(CompanionPlan {
            repo: repo.to_string(),
            prefix: MTP_PREFIX,
        });
    }
    let bundled_table = files.iter().any(|f| f.path.starts_with("ple_ngram"));
    if let Some(repo) = text("ple_table_repo").filter(|_| !bundled_table) {
        out.push(CompanionPlan {
            repo: repo.to_string(),
            prefix: PLE_PREFIX,
        });
    }
    out
}

/// The manifest config of a pack: format `lamq`, the family and chat facts of `config.json`,
/// the pack tier as the quantisation label, and the manifest's memory figures in `extra`.
/// Vision is not advertised: the pack's vision tower comes from separate tier repositories
/// that Alkahest does not pull.
pub fn lamq_config(
    manifest: &serde_json::Value,
    facts: &SnapshotFacts,
    info: &ModelInfo,
) -> ModelConfig {
    let text = |k: &str| manifest.get(k).and_then(serde_json::Value::as_str);
    let mut config = ModelConfig {
        model_format: "lamq".into(),
        model_family: facts.family.clone(),
        file_type: text("tier")
            .or_else(|| text("split_tag"))
            .unwrap_or("lamq")
            .to_string(),
        capabilities: facts
            .capabilities
            .iter()
            .filter(|c| *c != "vision")
            .cloned()
            .collect(),
        context_length: facts.context_length,
        embedding_length: facts.embedding_length,
        ..ModelConfig::default()
    };
    if let Some(tag) = &info.pipeline_tag {
        config
            .extra
            .insert("pipeline_tag".into(), serde_json::json!(tag));
    }
    for (key, field) in [
        ("lamq_format", "format"),
        ("lamq_base_model", "model"),
        ("lamq_ram_weights_gb", "ram_weights_gb"),
    ] {
        if let Some(v) = manifest.get(field) {
            config.extra.insert(key.into(), v.clone());
        }
    }
    config
}

/// Pulls the pack behind `info` and its companions as one snapshot named
/// `hf.co/<org>/<repo>:lamq`.
pub(crate) async fn pull_lamq(
    transfer: &Transfer,
    client: &HfClient,
    hf: &HfRef,
    overlays: Option<&ModelOverlays>,
    info: &ModelInfo,
) -> Result<HfPullOutcome, HfPullError> {
    let repo = hf.repo_id();
    let rev = info
        .sha
        .clone()
        .unwrap_or_else(|| crate::DEFAULT_REVISION.to_string());
    let bytes = client.file_bytes(&repo, &rev, "manifest.json").await?;
    let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if supported_format(&manifest).is_none() {
        return Err(HfPullError::UnsupportedLamq {
            repo,
            format: manifest
                .get("format")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            supported: FORMATS.join(", "),
        });
    }
    let listing: Vec<RepoFile> = info.siblings.iter().map(RepoFile::from).collect();
    let files = select_pack_files(&listing);
    let mut companions = Vec::new();
    for plan in companions_of(&manifest, &listing) {
        let cinfo = client.model_info(&plan.repo, None).await?;
        let cfiles: Vec<RepoFile> = cinfo.siblings.iter().map(RepoFile::from).collect();
        companions.push(Companion {
            revision: cinfo
                .sha
                .clone()
                .unwrap_or_else(|| crate::DEFAULT_REVISION.to_string()),
            repo: plan.repo,
            prefix: plan.prefix.to_string(),
            files: select_pack_files(&cfiles),
        });
    }
    let name = ModelName::new("hf.co", hf.org(), hf.repo(), TAG)?;
    crate::safetensors::install_snapshot(
        transfer,
        client,
        overlays,
        info,
        &repo,
        files,
        companions,
        name,
        Flavour::Lamq,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(p: &str) -> RepoFile {
        RepoFile {
            path: p.into(),
            size: Some(1),
            sha256: None,
        }
    }

    #[test]
    fn detects_packs_by_manifest_and_first_layer() {
        assert!(is_lamq_repo(&[
            file("manifest.json"),
            file("layer_00_packed.safetensors")
        ]));
        assert!(!is_lamq_repo(&[
            file("manifest.json"),
            file("model.safetensors")
        ]));
    }

    #[test]
    fn pack_files_are_the_root_minus_card_and_dotfiles() {
        let got = select_pack_files(&[
            file("layer_00_cold.bin"),
            file(".gitattributes"),
            file("README.md"),
            file("sub/x.bin"),
            file("manifest.json"),
        ]);
        let paths: Vec<_> = got.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["layer_00_cold.bin", "manifest.json"]);
    }

    #[test]
    fn whole_qwen4_packs_get_the_default_mtp_and_split_packs_none() {
        let whole = serde_json::json!({"format": "qwen4-packed-1"});
        assert_eq!(
            companions_of(&whole, &[file("ple_ngram.bin")]),
            [CompanionPlan {
                repo: QWEN4_MTP_REPO.into(),
                prefix: MTP_PREFIX
            }]
        );
        let split = serde_json::json!({"format": "qwen4-packed-1-split"});
        assert!(companions_of(&split, &[file("ple_ngram.bin")]).is_empty());
    }

    #[test]
    fn declared_companions_win_and_bundled_tables_are_not_fetched() {
        let m = serde_json::json!({
            "format": "qwen4-packed-1-split",
            "mtp_repo": "org/mtp",
            "ple_table_repo": "org/table",
        });
        assert_eq!(
            companions_of(&m, &[]),
            [
                CompanionPlan {
                    repo: "org/mtp".into(),
                    prefix: MTP_PREFIX
                },
                CompanionPlan {
                    repo: "org/table".into(),
                    prefix: PLE_PREFIX
                }
            ]
        );
        assert_eq!(companions_of(&m, &[file("ple_ngram_index.bin")]).len(), 1);
        let local = serde_json::json!({"format": "qwen4-packed-1", "mtp_repo": "../x/y"});
        assert!(
            companions_of(&local, &[])
                .iter()
                .all(|c| c.repo == QWEN4_MTP_REPO)
        );
    }

    #[test]
    fn only_known_formats_are_supported() {
        assert_eq!(
            supported_format(&serde_json::json!({"format": "qwen4-packed-1-split"})),
            Some("qwen4-packed-1-split")
        );
        assert_eq!(
            supported_format(&serde_json::json!({"format": "turbo4-packed-1"})),
            None
        );
    }
}
