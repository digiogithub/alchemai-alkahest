//! `cargo xtask engines-bump <id> [<tag>]`: moves a GitHub-pinned engine recipe in
//! `catalog/engines/<id>.toml` to a newer upstream release (ALK-US-0147).
//!
//! The rewrite is textual so comments and layout survive: every occurrence of the old tag
//! becomes the new tag (the `version`, the asset URLs, the source `rev`, the header comment),
//! then the `sha256` and `size` lines that follow each release-asset URL are replaced with the
//! digest and size GitHub reports for that asset. An asset of the old pin that the new release
//! lacks is an error: the maintainer decides how to rename or drop the variant, nothing is
//! written. Without `<tag>` the newest stable release of the recipe's tag family is used.
//!
//! Afterwards run `cargo xtask catalog-index --sync-recipes` to refresh the index and the
//! `recipes/` copy, and the opt-in install tests.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::engines::{Curl, Http, Upstream, newer_github, parse_pin};

/// One asset of a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    /// File name.
    pub name: String,
    /// Hex SHA-256 (the `sha256:` prefix of GitHub's `digest` stripped).
    pub sha256: String,
    /// Size in bytes.
    pub size: u64,
}

/// Entry point: `rest` is `<id> [<tag>]`.
pub fn run(root: &Path, rest: &[String]) -> Result<bool> {
    let (id, tag) = match rest {
        [id] => (id.as_str(), None),
        [id, tag] => (id.as_str(), Some(tag.as_str())),
        _ => bail!("usage: cargo xtask engines-bump <id> [<tag>]"),
    };
    let path = root
        .join("catalog")
        .join("engines")
        .join(format!("{id}.toml"));
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let pin = parse_pin(&text)?;
    let Upstream::GitHub(repo) = &pin.upstream else {
        bail!("engines-bump: {id} is not pinned to GitHub releases");
    };
    let tag = match tag {
        Some(t) => t.to_owned(),
        None => {
            let body = Curl.get(&format!(
                "https://api.github.com/repos/{repo}/releases?per_page=50"
            ))?;
            let releases: Value = serde_json::from_str(&body)?;
            let list = releases.as_array().cloned().unwrap_or_default();
            match newer_github(&pin, &list) {
                Some(n) => n.latest,
                None => {
                    println!("{id} {} is already the newest release", pin.version);
                    return Ok(true);
                }
            }
        }
    };
    let assets = release_assets(&Curl, repo, &tag)?;
    let new_text = bump_text(&text, &pin.version, &tag, &assets)?;
    fs::write(&path, new_text).with_context(|| format!("writing {}", path.display()))?;
    println!(
        "{id}: {} -> {tag} in {}\nNext: cargo xtask catalog-index --sync-recipes",
        pin.version,
        path.display()
    );
    Ok(true)
}

/// The assets of release `tag` of `repo`, with digests.
pub fn release_assets(http: &dyn Http, repo: &str, tag: &str) -> Result<Vec<ReleaseAsset>> {
    let body = http.get(&format!(
        "https://api.github.com/repos/{repo}/releases/tags/{tag}"
    ))?;
    let v: Value = serde_json::from_str(&body).context("parsing GitHub release")?;
    let list = v["assets"]
        .as_array()
        .ok_or_else(|| anyhow!("release {tag} of {repo} has no assets"))?;
    list.iter()
        .map(|a| {
            let name = a["name"].as_str().unwrap_or_default().to_owned();
            let digest = a["digest"]
                .as_str()
                .and_then(|d| d.strip_prefix("sha256:"))
                .ok_or_else(|| anyhow!("asset {name} has no sha256 digest"))?;
            Ok(ReleaseAsset {
                sha256: digest.to_owned(),
                size: a["size"].as_u64().unwrap_or(0),
                name,
            })
        })
        .collect()
}

/// Rewrites recipe text from tag `old` to tag `new`.
///
/// Fails when an asset URL of the recipe has no counterpart in `assets`, so a renamed or
/// dropped upstream build never yields a recipe with a stale digest.
pub fn bump_text(text: &str, old: &str, new: &str, assets: &[ReleaseAsset]) -> Result<String> {
    if old == new {
        bail!("the recipe is already at {new}");
    }
    let mut out = Vec::new();
    let mut pending: Option<&ReleaseAsset> = None;
    let mut missing = Vec::new();
    for original in text.lines() {
        // A hex digest may contain the tag's characters (`b12387` is valid hex): never rewrite it.
        let line = if original.trim_start().starts_with("sha256 = ") {
            original.to_owned()
        } else {
            original.replace(old, new)
        };
        let line = line.as_str();
        let trimmed = line.trim_start();
        if let Some(url) = trimmed
            .strip_prefix("url = \"")
            .and_then(|r| r.strip_suffix('"'))
        {
            pending = None;
            if url.contains("/releases/download/") {
                let name = url.rsplit('/').next().unwrap_or_default();
                match assets.iter().find(|a| a.name == name) {
                    Some(a) => pending = Some(a),
                    None => missing.push(name.to_owned()),
                }
            }
            out.push(line.to_owned());
            continue;
        }
        if let Some(a) = pending {
            let indent = &line[..line.len() - trimmed.len()];
            if trimmed.starts_with("sha256 = ") {
                out.push(format!("{indent}sha256 = \"{}\"", a.sha256));
                continue;
            }
            if trimmed.starts_with("size = ") {
                out.push(format!("{indent}size = {}", a.size));
                continue;
            }
            if trimmed.starts_with('[') {
                pending = None;
            }
        }
        out.push(line.to_owned());
    }
    if !missing.is_empty() {
        bail!(
            "release {new} has no asset named: {}; edit those variants by hand",
            missing.join(", ")
        );
    }
    let mut s = out.join("\n");
    if text.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECIPE: &str = r#"# Pinned to b1.
id = "llama-cpp"
version = "b1"
homepage = "https://github.com/o/r"

[[variants."cpu".assets]]
os = "linux"
url = "https://github.com/o/r/releases/download/b1/llama-b1-bin-ubuntu-x64.tar.gz"
sha256 = "aa"
size = 1
format = "tar.gz"
[variants."cpu".source]
rev = "b1"
"#;

    fn asset(name: &str, sha: &str, size: u64) -> ReleaseAsset {
        ReleaseAsset {
            name: name.into(),
            sha256: sha.into(),
            size,
        }
    }

    #[test]
    fn rewrites_tag_digest_and_size() {
        let out = bump_text(
            RECIPE,
            "b1",
            "b2",
            &[asset("llama-b2-bin-ubuntu-x64.tar.gz", "bb", 2)],
        )
        .unwrap();
        assert!(out.contains("version = \"b2\""));
        assert!(out.contains("rev = \"b2\""));
        assert!(out.contains("download/b2/llama-b2-bin-ubuntu-x64.tar.gz"));
        assert!(out.contains("sha256 = \"bb\""));
        assert!(out.contains("size = 2"));
        assert!(!out.contains("\"aa\""));
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn missing_asset_is_an_error() {
        let err = bump_text(RECIPE, "b1", "b2", &[]).unwrap_err();
        assert!(err.to_string().contains("llama-b2-bin-ubuntu-x64.tar.gz"));
    }

    #[test]
    fn same_tag_is_refused() {
        assert!(bump_text(RECIPE, "b1", "b1", &[]).is_err());
    }
}
