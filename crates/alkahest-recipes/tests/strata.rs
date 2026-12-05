//! The built-in Strata recipe (ALK-US-0154): the pins of the signed feed (sequence 144), the
//! libgomp exclusion (#2881), the bundled CUDA libraries' directory and variant selection by
//! driver. No network.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_recipes::{AcceleratorKind, Catalog, Host, builtin_engine_id, engine_license_text};
use alkahest_sysinfo::{CpuInfo, GpuInfo, GpuVendor, MemoryInfo, MetalInfo, SystemInfo};

const LIBGOMP: [&str; 4] = [
    "libgomp.so.1",
    "licenses/GPL-3.txt",
    "licenses/libgomp.txt",
    "licenses/libgomp-copyright.txt",
];

fn nvidia(cuda: (u32, u32)) -> SystemInfo {
    SystemInfo {
        cpu: CpuInfo {
            model: String::new(),
            physical_cores: 4,
            logical_cores: 8,
            arch: "x86_64".into(),
            flags: vec![],
        },
        memory: MemoryInfo::default(),
        gpus: vec![GpuInfo {
            index: 0,
            vendor: GpuVendor::Nvidia,
            name: "gpu".into(),
            vram_total_bytes: 20 << 30,
            vram_free_bytes: None,
            driver_version: None,
            cuda_version: Some(cuda),
            compute_capability: None,
        }],
        vulkan: false,
        rocm_runtime: false,
        metal: None::<MetalInfo>,
    }
}

#[test]
fn strata_is_a_builtin_engine_with_its_licence() {
    assert_eq!(builtin_engine_id("strata"), Some("strata"));
    assert_eq!(builtin_engine_id("strata-inkling"), Some("strata"));
    let text = engine_license_text("strata").unwrap();
    assert!(text.starts_with("MIT License"));
    assert!(text.contains("Niko1221"));
}

#[test]
fn linux_variants_carry_the_feed_pins_and_drop_libgomp() {
    let catalog = Catalog::builtin();
    let linux = Host::new("linux", "x86_64");
    for (variant, cuda, size, sha) in [
        (
            "cuda12.9",
            (12, 9),
            667_986_515,
            "3253833b3302480619dea38feefcd236f2cfe2b1bbb3edbae242330b59e1df93",
        ),
        (
            "cuda13.0",
            (13, 0),
            467_402_705,
            "80ada2c5b61606b2e2d655181b4eabada15b63e38989e840ecd59ba26a1107f4",
        ),
    ] {
        let r = catalog
            .resolve("strata", None, Some(variant), None, &linux)
            .unwrap();
        assert_eq!(r.tag, "0.1.73");
        assert!(r.base.is_none(), "strata is its own family");
        assert_eq!(r.license.as_deref(), Some("MIT"));
        assert_eq!(r.executable, "strata-inkling");
        assert_eq!(r.library_dirs, ["."]);
        assert_eq!(r.accelerator, AcceleratorKind::Cuda);
        assert_eq!(r.cuda, Some(cuda));
        let a = r.asset_for(&linux).unwrap();
        assert!(a.url.starts_with(
            "https://github.com/Niko1221/Strata/releases/download/v0.2.25/strata-inkling-0.1.73-linux-x86_64-cuda-"
        ));
        assert_eq!(a.size, Some(size));
        assert_eq!(a.sha256.as_deref(), Some(sha));
        assert_eq!(a.strip_components, 0);
        assert_eq!(a.exclude, LIBGOMP);
        assert!(!r.needs_source_build(&linux));
    }
}

#[test]
fn macos_metal_variant() {
    let catalog = Catalog::builtin();
    let mac = Host::new("macos", "aarch64");
    let r = catalog
        .resolve("strata", None, Some("metal"), None, &mac)
        .unwrap();
    let a = r.asset_for(&mac).unwrap();
    assert!(
        a.url
            .ends_with("strata-inkling-0.1.73-macos-arm64-metal.tar.gz")
    );
    assert_eq!(a.size, Some(1_073_824));
    assert_eq!(
        a.sha256.as_deref(),
        Some("7329a34219d9557ba54ea1342b647e29ae6179691ddd4fde2aeb57aba0ad9cd7")
    );
    assert!(a.exclude.is_empty());
    assert!(r.asset_for(&Host::new("linux", "x86_64")).is_none());
}

#[test]
fn the_driver_picks_the_cuda_package() {
    let catalog = Catalog::builtin();
    let linux = Host::new("linux", "x86_64");
    let pick = |cuda| {
        catalog
            .resolve("strata", None, None, Some(&nvidia(cuda)), &linux)
            .map(|r| r.variant.clone())
    };
    assert_eq!(pick((13, 2)).unwrap(), "cuda13.0");
    assert_eq!(pick((12, 9)).unwrap(), "cuda12.9");
    assert!(pick((12, 4)).is_err(), "no package for a CUDA 12.4 driver");
}
