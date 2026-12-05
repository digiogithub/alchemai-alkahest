//! The tokenizer the bridge needs, exported from the model by the engine itself.
//!
//! `strata-inkling --export-tokenizer <model> <dir>` writes `tokenizer.hf.json` and
//! `chat_template.jinja` into `<dir>` in a few seconds. The Strata engine adapter points the
//! bridge at a per-model cache directory (keyed by the weights digest, under Alkahest's cache
//! directory, never inside a model store) and passes `--export-from <model>`; the first launch
//! of a model exports there, later launches reuse the files. Doing it here, in the engine
//! process Alkahest supervises, keeps the adapter a pure description and puts the export under
//! the launch timeout and in the engine log.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::EXPORTED_TEMPLATE;
use crate::error::BridgeError;

/// The tokenizer file `strata-inkling --export-tokenizer` writes.
pub const EXPORTED_TOKENIZER: &str = "tokenizer.hf.json";

/// Makes sure `tokenizer` and the chat template next to it ([`EXPORTED_TEMPLATE`]) exist,
/// running `<engine> --export-tokenizer <model> <tmp>` when either is missing. Returns whether
/// an export ran.
///
/// The export goes to a private temporary directory beside the target and its files are
/// renamed into place, template first and tokenizer last, so the tokenizer's presence means
/// a complete export and two launches racing on the same model never see half a file.
pub fn ensure_tokenizer(
    engine: &Path,
    model: &Path,
    tokenizer: &Path,
) -> Result<bool, BridgeError> {
    let dir = tokenizer
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let template = dir.join(EXPORTED_TEMPLATE);
    if tokenizer.is_file() && template.is_file() {
        return Ok(false);
    }
    let fail = |reason: String| BridgeError::TokenizerExport {
        model: model.to_path_buf(),
        dir: dir.clone(),
        reason,
    };
    std::fs::create_dir_all(&dir).map_err(|e| fail(format!("creating the directory: {e}")))?;
    let tmp: PathBuf = dir.join(format!(".export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| fail(format!("creating {}: {e}", tmp.display())))?;
    tracing::info!(model = %model.display(), dir = %dir.display(), "exporting the tokenizer");
    let result = run_export(engine, model, &tmp).and_then(|()| {
        let tok = tmp.join(EXPORTED_TOKENIZER);
        let tmpl = tmp.join(EXPORTED_TEMPLATE);
        if !tok.is_file() || !tmpl.is_file() {
            return Err(format!(
                "the engine wrote no {EXPORTED_TOKENIZER} and {EXPORTED_TEMPLATE}"
            ));
        }
        std::fs::rename(&tmpl, &template).map_err(|e| format!("moving the template: {e}"))?;
        std::fs::rename(&tok, tokenizer).map_err(|e| format!("moving the tokenizer: {e}"))?;
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&tmp);
    result.map(|()| true).map_err(fail)
}

/// Runs the export command; the error carries the exit status and the end of its stderr.
fn run_export(engine: &Path, model: &Path, out: &Path) -> Result<(), String> {
    let output = Command::new(engine)
        .arg("--export-tokenizer")
        .arg(model)
        .arg(out)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("running {}: {e}", engine.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let tail: String = stderr
        .lines()
        .rev()
        .take(5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "{} exited with {}: {tail}",
        engine.display(),
        output.status
    ))
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A fake engine: a shell script that writes both files (or fails) and counts its runs.
    fn fake_engine(dir: &Path, ok: bool) -> PathBuf {
        let path = dir.join("fake-strata");
        let body = if ok {
            "#!/bin/sh\n[ \"$1\" = --export-tokenizer ] || exit 9\necho run >> \"$(dirname \"$0\")/runs\"\n\
             printf '{}' > \"$3/tokenizer.hf.json\"\nprintf 'tmpl' > \"$3/chat_template.jinja\"\n"
        } else {
            "#!/bin/sh\necho 'cannot read model' >&2\nexit 3\n"
        };
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn exports_once_then_reuses() {
        let d = tempfile::tempdir().unwrap();
        let engine = fake_engine(d.path(), true);
        let tok = d.path().join("cache/sha256-abc/tokenizer.hf.json");
        assert!(ensure_tokenizer(&engine, Path::new("/m.gguf"), &tok).unwrap());
        assert_eq!(std::fs::read_to_string(&tok).unwrap(), "{}");
        let tmpl = tok.parent().unwrap().join(EXPORTED_TEMPLATE);
        assert_eq!(std::fs::read_to_string(tmpl).unwrap(), "tmpl");
        assert!(!ensure_tokenizer(&engine, Path::new("/m.gguf"), &tok).unwrap());
        let runs = std::fs::read_to_string(d.path().join("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1);
        // No temporary directory is left behind.
        let left: Vec<_> = std::fs::read_dir(tok.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".export-"))
            .collect();
        assert!(left.is_empty());
    }

    #[test]
    fn a_failing_export_names_the_reason() {
        let d = tempfile::tempdir().unwrap();
        let engine = fake_engine(d.path(), false);
        let tok = d.path().join("c/tokenizer.hf.json");
        let e = ensure_tokenizer(&engine, Path::new("/m.gguf"), &tok)
            .unwrap_err()
            .to_string();
        assert!(e.contains("cannot read model"), "{e}");
        assert!(!tok.exists());
    }
}
