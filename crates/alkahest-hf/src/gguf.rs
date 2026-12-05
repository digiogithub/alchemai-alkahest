//! Choosing GGUF files in a repository: quant detection, shard grouping, `mmproj` detection,
//! and the companions that are not models of their own: speculative drafters
//! (`dspark-*.gguf`, ALK-US-0151) and LoRA adapters (`*-lora-*.gguf`, ALK-US-0152).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::types::RepoFile;

/// Quantisations tried in order when the user names none: balanced quality and size first.
pub const DEFAULT_QUANT_PREFERENCE: &[&str] = &[
    "Q4_K_M", "Q4_K_S", "Q4_0", "Q5_K_M", "Q5_K_S", "Q6_K", "Q8_0", "IQ4_XS", "Q3_K_M", "Q4_1",
    "Q5_0", "Q3_K_L", "Q3_K_S", "Q2_K", "MXFP4", "F16", "BF16",
];

/// Preference for the multimodal projector: half precision first.
const MMPROJ_PREFERENCE: &[&str] = &["F16", "BF16", "Q8_0", "F32"];

#[allow(clippy::expect_used)] // constant pattern, covered by tests
static QUANT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[^a-z0-9])((?:IQ|Q)\d(?:_[A-Z0-9]+)*|BF16|F16|F32|MXFP4(?:_MOE)?|PQ2_0|PTQ1_0|TQ[12]_0)(?:[^a-z0-9]|$)",
    )
    .expect("quant regex is valid")
});

#[allow(clippy::expect_used)] // constant pattern, covered by tests
static SHARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.*)-(\d{5})-of-(\d{5})\.gguf$").expect("shard regex is valid")
});

/// The quantisation named in a file path (`Q4_K_M`, `IQ3_XS`, `F16`, ...), upper-cased. The
/// last match wins because the quant sits at the end of the usual names.
pub fn detect_quant(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name
        .strip_suffix(".gguf")
        .or_else(|| name.strip_suffix(".GGUF"))
        .unwrap_or(name);
    QUANT_RE
        .captures_iter(name)
        .last()
        .map(|c| c[1].to_ascii_uppercase())
}

/// Whether the file is a multimodal projector (`mmproj-*.gguf`).
pub fn is_mmproj(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
        .contains("mmproj")
}

/// File-name prefixes of speculative-decoding drafters published next to their target model
/// (Unsloth's `dspark-<Model>-Q8_0.gguf`, DFlash and EAGLE-3 heads, `mtp-<Model>-Q8_0.gguf`
/// multi-token-prediction sidecars).
const DRAFTER_PREFIXES: &[&str] = &[
    "dspark-", "dflash-", "dflash2-", "eagle3-", "draft-", "mtp-",
];

/// Whether a drafter file is a multi-token-prediction sidecar (`mtp-*.gguf`): the MTP head
/// split out of a model that usually embeds it as well (Unsloth's Qwen4 GGUFs carry
/// `blk.N.nextn.*` in their first shard), so it is never shipped by default.
pub fn is_mtp_sidecar(path: &str) -> bool {
    base_name(path).starts_with("mtp-")
}

#[allow(clippy::expect_used)] // constant pattern, covered by tests
static LORA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[-_.])lora(?:[-_.]|$)").expect("lora regex is valid"));

fn base_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

/// Whether the file is a speculative-decoding drafter for the repository's model rather than
/// a model variant (`dspark-Inkling-2-Mini-Q8_0.gguf`, `x-draft.gguf`).
pub fn is_drafter(path: &str) -> bool {
    let name = base_name(path);
    DRAFTER_PREFIXES.iter().any(|p| name.starts_with(p))
        || name.ends_with("-draft.gguf")
        || name.contains("-draft-")
}

/// Whether the file is a LoRA adapter (`Model-lora-F16.gguf`, `lora_x.gguf`): it needs a base
/// model and is never a variant of its own.
pub fn is_lora(path: &str) -> bool {
    LORA_RE.is_match(&base_name(path))
}

/// The drafter GGUFs of a repository.
pub fn drafter_files(files: &[RepoFile]) -> Vec<RepoFile> {
    files
        .iter()
        .filter(|f| f.path.to_ascii_lowercase().ends_with(".gguf") && is_drafter(&f.path))
        .cloned()
        .collect()
}

/// The LoRA adapter GGUFs of a repository.
pub fn lora_files(files: &[RepoFile]) -> Vec<RepoFile> {
    files
        .iter()
        .filter(|f| f.path.to_ascii_lowercase().ends_with(".gguf") && is_lora(&f.path))
        .cloned()
        .collect()
}

/// Picks the drafter to ship with a model: files at the repository root before files in
/// folders (Unsloth keeps superseded formats in `*_Old` and `*_Support` folders), names
/// without `old`, then `Q8_0`, then the smallest. MTP sidecars ([`is_mtp_sidecar`]) are not
/// picked: the model's own GGUF embeds the head and `draft = true` drafts with it.
pub fn pick_drafter(drafters: &[RepoFile]) -> Option<&RepoFile> {
    drafters
        .iter()
        .filter(|f| !is_mtp_sidecar(&f.path))
        .min_by_key(|f| {
            let lower = f.path.to_ascii_lowercase();
            (
                lower.contains('/'),
                lower.contains("old"),
                detect_quant(&f.path).as_deref() != Some("Q8_0"),
                f.size.unwrap_or(u64::MAX),
            )
        })
}

/// A loadable model: one GGUF file or all shards of a split model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufVariant {
    /// Detected quantisation, if the name carries one.
    pub quant: Option<String>,
    /// Files in shard order (one entry for unsplit models).
    pub files: Vec<RepoFile>,
}

impl GgufVariant {
    /// Total size of all shards; `None` if any size is unknown.
    pub fn size(&self) -> Option<u64> {
        self.files.iter().map(|f| f.size).sum()
    }

    /// The file to hand to the engine (first shard).
    pub fn primary(&self) -> &RepoFile {
        &self.files[0]
    }

    /// Whether this is an Unsloth Dynamic quant: the file name carries `UD-<quant>`
    /// (`Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf`).
    pub fn is_dynamic(&self) -> bool {
        self.quant.as_ref().is_some_and(|q| {
            base_name(&self.primary().path).contains(&format!("ud-{}", q.to_ascii_lowercase()))
        })
    }

    /// The quant as the publisher names it: `UD-Q4_K_XL` for an Unsloth Dynamic quant, else
    /// [`GgufVariant::quant`].
    pub fn label(&self) -> Option<String> {
        let q = self.quant.clone()?;
        Some(if self.is_dynamic() {
            format!("UD-{q}")
        } else {
            q
        })
    }
}

/// `UD-Q4_K_XL` / `ud_q4_k_xl` -> `Q4_K_XL`: the quant without Unsloth's Dynamic prefix, or
/// `None` when the name has no such prefix.
pub fn strip_dynamic(quant: &str) -> Option<&str> {
    let p = quant.get(..3)?;
    p.eq_ignore_ascii_case("ud-")
        .then(|| &quant[3..])
        .or_else(|| p.eq_ignore_ascii_case("ud_").then(|| &quant[3..]))
}

/// Groups the GGUF files of a repository into variants, excluding projectors, drafters and
/// LoRA adapters. Sorted by path so results are stable.
pub fn gguf_variants(files: &[RepoFile]) -> Vec<GgufVariant> {
    let mut groups: BTreeMap<String, Vec<(u32, &RepoFile)>> = BTreeMap::new();
    for f in files {
        if !f.path.to_ascii_lowercase().ends_with(".gguf")
            || is_mmproj(&f.path)
            || is_drafter(&f.path)
            || is_lora(&f.path)
        {
            continue;
        }
        match SHARD_RE.captures(&f.path) {
            Some(c) => {
                let index = c[2].parse().unwrap_or(0);
                groups.entry(c[1].to_string()).or_default().push((index, f));
            }
            None => groups.entry(f.path.clone()).or_default().push((0, f)),
        }
    }
    groups
        .into_values()
        .map(|mut shards| {
            shards.sort_by_key(|(i, _)| *i);
            let files: Vec<RepoFile> = shards.into_iter().map(|(_, f)| f.clone()).collect();
            GgufVariant {
                quant: detect_quant(&files[0].path),
                files,
            }
        })
        .collect()
}

/// The `mmproj` files of a repository.
pub fn mmproj_files(files: &[RepoFile]) -> Vec<RepoFile> {
    files
        .iter()
        .filter(|f| f.path.to_ascii_lowercase().ends_with(".gguf") && is_mmproj(&f.path))
        .cloned()
        .collect()
}

/// Picks the projector matching the main model: half precision first, then the rest of
/// [`MMPROJ_PREFERENCE`], else the first one.
pub fn pick_mmproj(projectors: &[RepoFile]) -> Option<&RepoFile> {
    MMPROJ_PREFERENCE
        .iter()
        .find_map(|q| {
            projectors
                .iter()
                .find(|f| detect_quant(&f.path).as_deref() == Some(q))
        })
        .or_else(|| projectors.first())
}

/// Picks a variant. With `requested` (case-insensitive, e.g. `q4_k_m`) only an exact quant
/// match qualifies; Unsloth's Dynamic spelling (`UD-Q4_K_XL`, how its model cards and
/// `llama-server -hf` name the quant) matches the Dynamic variant of that quant. Without it the
/// first hit of [`DEFAULT_QUANT_PREFERENCE`] wins, then the smallest variant, so a repository
/// with unusual names still resolves.
pub fn pick_variant<'a>(
    variants: &'a [GgufVariant],
    requested: Option<&str>,
) -> Option<&'a GgufVariant> {
    if let Some(want) = requested {
        let (want, dynamic) = match strip_dynamic(want) {
            Some(base) => (base.to_ascii_uppercase(), true),
            None => (want.to_ascii_uppercase(), false),
        };
        let mut hits = variants
            .iter()
            .filter(|v| v.quant.as_deref() == Some(want.as_str()));
        return if dynamic {
            hits.find(|v| v.is_dynamic())
        } else {
            hits.next()
        };
    }
    DEFAULT_QUANT_PREFERENCE
        .iter()
        .find_map(|q| variants.iter().find(|v| v.quant.as_deref() == Some(*q)))
        .or_else(|| variants.iter().min_by_key(|v| v.size().unwrap_or(u64::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64) -> RepoFile {
        RepoFile {
            path: path.into(),
            size: Some(size),
            sha256: None,
        }
    }

    #[test]
    fn detects_common_quant_spellings() {
        for (name, quant) in [
            ("Llama-3.2-3B-Instruct-Q4_K_M.gguf", "Q4_K_M"),
            ("mistral-7b-v0.1.Q5_K_S.gguf", "Q5_K_S"),
            ("model_Q8_0.gguf", "Q8_0"),
            ("gemma-2-9b-it-IQ4_XS.gguf", "IQ4_XS"),
            ("Qwen3-4B-f16.gguf", "F16"),
            ("sub/dir/Qwen3-4B-BF16.gguf", "BF16"),
            ("Bonsai-8B-PQ2_0.gguf", "PQ2_0"),
            ("x-Q4_K_M-00001-of-00002.gguf", "Q4_K_M"),
        ] {
            assert_eq!(detect_quant(name).as_deref(), Some(quant), "{name}");
        }
        assert_eq!(detect_quant("Qwen3-4B.gguf"), None);
        assert_eq!(detect_quant("README.md"), None);
    }

    #[test]
    fn mmproj_is_detected_and_excluded_from_variants() {
        let files = vec![
            file("llava-v1.6-Q4_K_M.gguf", 4),
            file("mmproj-model-f16.gguf", 1),
            file("config.json", 1),
        ];
        assert!(is_mmproj("mmproj-model-f16.gguf"));
        let v = gguf_variants(&files);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].primary().path, "llava-v1.6-Q4_K_M.gguf");
        let mm = mmproj_files(&files);
        assert_eq!(mm.len(), 1);
        assert_eq!(pick_mmproj(&mm).unwrap().path, "mmproj-model-f16.gguf");
    }

    #[test]
    fn drafters_and_loras_are_companions_not_variants() {
        let files = vec![
            file("Inkling-2-Mini-UD-Q4_K_XL.gguf", 17),
            file("Inkling-2-Mini-Q8_0.gguf", 27),
            file("dspark-Inkling-2-Mini-Q8_0.gguf", 5),
            file("Old/dspark-Inkling-2-Mini-Q8_0.gguf", 4),
            file("dspark-Inkling-2-Mini-Q8_0_Old.gguf", 4),
            file("Inkling-2-Mini-pi-adapted-lora-F16.gguf", 1),
            file("Flora-7B-Q4_K_M.gguf", 4),
        ];
        let v: Vec<_> = gguf_variants(&files)
            .into_iter()
            .map(|v| v.primary().path.clone())
            .collect();
        assert_eq!(
            v,
            [
                "Flora-7B-Q4_K_M.gguf",
                "Inkling-2-Mini-Q8_0.gguf",
                "Inkling-2-Mini-UD-Q4_K_XL.gguf"
            ]
        );
        let d = drafter_files(&files);
        assert_eq!(d.len(), 3);
        assert_eq!(
            pick_drafter(&d).unwrap().path,
            "dspark-Inkling-2-Mini-Q8_0.gguf"
        );
        let l = lora_files(&files);
        assert_eq!(l.len(), 1);
        assert!(is_lora("adapter_LoRA.gguf"));
        assert!(!is_lora("Flora-7B-Q4_K_M.gguf"));
    }

    /// The layout of unsloth/Qwen4-35B-A3B-GGUF: Dynamic quants split in two (weights, then
    /// the engram table), a plain Q8_0, and an MTP sidecar in a folder.
    fn qwen4_repo() -> Vec<RepoFile> {
        vec![
            file("Q8_0/Qwen4-35B-A3B-Q8_0-00001-of-00002.gguf", 38),
            file("Q8_0/Qwen4-35B-A3B-Q8_0-00002-of-00002.gguf", 21),
            file(
                "UD-Q4_K_XL/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf",
                24,
            ),
            file(
                "UD-Q4_K_XL/Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf",
                11,
            ),
            file("UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf", 23),
            file("UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf", 11),
            file("MTP/mtp-Qwen4-35B-A3B-Q8_0.gguf", 2),
            file("mmproj-F16.gguf", 1),
        ]
    }

    #[test]
    fn unsloth_dynamic_spelling_selects_the_dynamic_quant() {
        let v = gguf_variants(&qwen4_repo());
        assert_eq!(v.len(), 3, "the MTP sidecar is not a variant: {v:?}");
        for want in ["UD-Q4_K_XL", "ud-q4_k_xl", "UD_Q4_K_XL", "Q4_K_XL"] {
            let got = pick_variant(&v, Some(want)).unwrap();
            assert_eq!(got.files.len(), 2, "{want}");
            assert_eq!(got.label().as_deref(), Some("UD-Q4_K_XL"), "{want}");
        }
        assert!(pick_variant(&v, Some("UD-Q8_0")).is_none());
        assert_eq!(
            pick_variant(&v, Some("Q8_0")).unwrap().label().as_deref(),
            Some("Q8_0")
        );
        assert_eq!(strip_dynamic("UD-IQ4_XS"), Some("IQ4_XS"));
        assert_eq!(strip_dynamic("Q4_K_M"), None);
    }

    #[test]
    fn mtp_sidecars_are_drafters_never_shipped_by_default() {
        let files = qwen4_repo();
        let d = drafter_files(&files);
        assert_eq!(d.len(), 1);
        assert!(is_mtp_sidecar(&d[0].path));
        assert_eq!(pick_drafter(&d), None);
    }

    #[test]
    fn shards_are_grouped_in_order() {
        let files = vec![
            file("big-Q4_K_M-00002-of-00002.gguf", 10),
            file("big-Q4_K_M-00001-of-00002.gguf", 20),
            file("big-Q8_0.gguf", 50),
        ];
        let v = gguf_variants(&files);
        assert_eq!(v.len(), 2);
        let split = v.iter().find(|v| v.files.len() == 2).unwrap();
        assert_eq!(split.primary().path, "big-Q4_K_M-00001-of-00002.gguf");
        assert_eq!(split.size(), Some(30));
    }

    #[test]
    fn default_preference_prefers_q4_k_m() {
        let files = vec![
            file("m-Q8_0.gguf", 8),
            file("m-Q4_K_M.gguf", 4),
            file("m-Q2_K.gguf", 2),
        ];
        let v = gguf_variants(&files);
        assert_eq!(
            pick_variant(&v, None).unwrap().quant.as_deref(),
            Some("Q4_K_M")
        );
        assert_eq!(
            pick_variant(&v, Some("q8_0")).unwrap().quant.as_deref(),
            Some("Q8_0")
        );
        assert!(pick_variant(&v, Some("Q6_K")).is_none());
    }

    #[test]
    fn unusual_names_fall_back_to_the_smallest_file() {
        let files = vec![file("weird-a.gguf", 9), file("weird-b.gguf", 3)];
        let v = gguf_variants(&files);
        assert_eq!(
            pick_variant(&v, None).unwrap().primary().path,
            "weird-b.gguf"
        );
    }
}
