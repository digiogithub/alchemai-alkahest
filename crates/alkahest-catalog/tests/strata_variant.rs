//! The Strata variant of the official Inkling 2 Mini entry (ALK-US-0154): it parses and
//! validates, shares the UD-Q4_K_XL file (same digest, so one blob), carries no projector and
//! the older-layout DSpark drafter Strata 0.1.73 reads, is not the default tag, and pull records `engine = "strata"` as the recommended
//! engine, which is how the model opts in to Strata.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_catalog::pull::recommended;
use alkahest_catalog::{ModelEntry, ModelFileKind};

fn entry() -> ModelEntry {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../catalog/models/unsloth/inkling-2-mini.toml"
    );
    toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn strata_variant_shares_the_blob_and_opts_in() {
    let e = entry();
    e.validate("unsloth/inkling-2-mini").unwrap();
    assert_eq!(e.default_tag(), Some("ud-q4_k_xl"));
    let strata = e.variant(Some("ud-q4_k_xl-strata")).unwrap();
    let base = e.variant(Some("ud-q4_k_xl")).unwrap();
    assert_eq!(strata.engine.as_deref(), Some("strata"));
    assert_eq!(strata.quant.as_deref(), Some("UD-Q4_K_XL"));
    assert_eq!(strata.files.len(), 2);
    let model = &strata.files[0];
    assert_eq!(model.kind, ModelFileKind::Model);
    let draft = &strata.files[1];
    assert_eq!(draft.kind, ModelFileKind::Draft);
    assert_eq!(
        draft.filename.as_deref(),
        Some("dspark-Inkling-2-Mini-Q8_0_Old.gguf")
    );
    assert!(
        !strata
            .files
            .iter()
            .any(|f| f.kind == ModelFileKind::Projector)
    );
    let base_model = base
        .files
        .iter()
        .find(|f| f.kind == ModelFileKind::Model)
        .unwrap();
    assert_eq!(model.sha256, base_model.sha256);
    assert_eq!(model.size, base_model.size);
    let rec = recommended(strata).unwrap();
    assert_eq!(rec.engine.as_deref(), Some("strata"));
    // No num_ctx: Strata's own default context applies.
    assert_eq!(rec.context_length, None);
}
