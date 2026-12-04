//! `ADAPTER` in `create_model` (ALK-US-0152): GGUF LoRA blobs become adapter layers, other
//! files are refused, and new adapters replace the base's.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use alkahest_store::{AlkahestStore, CreateBase, CreateLayers, LayerKind, ModelSource};
use common::{gguf_bytes, gguf_bytes_with, name};

fn lora(tag: &str) -> Vec<u8> {
    gguf_bytes_with(
        "llama",
        1,
        0,
        None,
        &[
            ("general.type", "adapter"),
            ("adapter.type", "lora"),
            ("general.name", tag),
        ],
    )
}

fn adapters_of(store: &AlkahestStore, model: &str) -> Vec<String> {
    let m = store.read_manifest(&name(model)).unwrap().unwrap();
    m.manifest
        .layers
        .iter()
        .filter(|l| l.kind() == LayerKind::Adapter)
        .map(|l| l.digest.to_string())
        .collect()
}

#[test]
fn lora_blobs_become_adapter_layers_and_replace_the_base_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let store = AlkahestStore::open(tmp.path()).unwrap();
    let base = store
        .put_blob(&gguf_bytes("llama", 15, 4096, None))
        .unwrap();
    let a = store.put_blob(&lora("a")).unwrap();
    let b = store.put_blob(&lora("b")).unwrap();

    let layers = CreateLayers {
        adapters: vec![a],
        ..CreateLayers::default()
    };
    store
        .create_model(&name("with-a"), CreateBase::Blob(base), &layers)
        .unwrap();
    assert_eq!(adapters_of(&store, "with-a"), [a.to_string()]);

    // Building on that model with another adapter replaces it; without one, it is kept.
    let entry = ModelSource::get(&store, &name("with-a")).unwrap().unwrap();
    let layers = CreateLayers {
        adapters: vec![b],
        ..CreateLayers::default()
    };
    store
        .create_model(&name("with-b"), CreateBase::Model(&store, &entry), &layers)
        .unwrap();
    assert_eq!(adapters_of(&store, "with-b"), [b.to_string()]);
    store
        .create_model(
            &name("still-a"),
            CreateBase::Model(&store, &entry),
            &CreateLayers::default(),
        )
        .unwrap();
    assert_eq!(adapters_of(&store, "still-a"), [a.to_string()]);
}

#[test]
fn a_non_lora_adapter_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let store = AlkahestStore::open(tmp.path()).unwrap();
    let base = store
        .put_blob(&gguf_bytes("llama", 15, 4096, None))
        .unwrap();
    let not_lora = store
        .put_blob(&gguf_bytes("llama", 15, 4096, None))
        .unwrap();
    let junk = store.put_blob(b"not a gguf").unwrap();
    for bad in [not_lora, junk] {
        let layers = CreateLayers {
            adapters: vec![bad],
            ..CreateLayers::default()
        };
        let err = store
            .create_model(&name("bad"), CreateBase::Blob(base), &layers)
            .unwrap_err();
        assert!(err.to_string().contains("adapter"), "{err}");
    }
    assert!(store.read_manifest(&name("bad")).unwrap().is_none());
}
