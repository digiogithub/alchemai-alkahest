//! Command encoding and capability gating.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_strata::proto::percent_encode_path;
use alkahest_strata::{Capabilities, Command, EngineInfo, Event, GenOpts, Hold, ProtoError, Ready};

/// The INFO/READY pair of the pinned real engine (0.1.7x), as printed by `ink_serve.h`.
fn full_caps() -> Capabilities {
    let info = "INFO engine=strata-inkling-0.1.73 arch=inkling2_loop backend=cuda model=m.strata \
                layers=24 visits=48 vocab=200058 chunk=512 batch_slots=4 slot_read=1 shared_prefix=1 \
                kv_dtype=fp8 drafter=dspark drafting=dspark images=1 image_pad=200054 parallel=64 \
                ckpt_key=1 vision_reader=cpu slot_cache_mib=0";
    let Event::Info(info) = Event::parse(info) else {
        panic!("INFO did not parse")
    };
    let Event::Ready(ready) = Event::parse("READY 131072 stop hold holdb") else {
        panic!("READY did not parse")
    };
    Capabilities::new(info, ready)
}

/// An older engine: no optional capability at all.
fn bare_caps() -> Capabilities {
    let mut info = EngineInfo::default();
    info.set("engine", "strata-inkling-0.1.0");
    Capabilities::new(
        info,
        Ready {
            max_ctx: 4096,
            caps: vec!["stop".into()],
        },
    )
}

#[test]
fn encode_plain_verbs() {
    assert_eq!(Command::Stop.encode(), "STOP");
    assert_eq!(Command::Quit.encode(), "QUIT");
    assert_eq!(Command::Hello.encode(), "HELLO");
    assert_eq!(Command::Stats.encode(), "STATS");
    assert_eq!(Command::BStop { slot: 3 }.encode(), "BSTOP 3");
    assert_eq!(
        Command::Bco {
            slot: 2,
            ids: vec![1, 2, 3]
        }
        .encode(),
        "BCO 2 1,2,3"
    );
}

#[test]
fn encode_gen_without_keys() {
    let cmd = Command::Gen {
        max_new: 16,
        opts: GenOpts::default(),
        ids: vec![200028, 5, 6],
    };
    assert_eq!(cmd.encode(), "GEN 16 200028,5,6");
}

#[test]
fn encode_gen_like_control() {
    let cmd = Command::Gen {
        max_new: 4096,
        opts: GenOpts {
            temperature: Some(1.0),
            seed: Some(7),
            ..GenOpts::default()
        },
        ids: vec![200028, 200015, 200019],
    };
    assert_eq!(
        cmd.encode(),
        "GEN 4096 temperature=1 seed=7 200028,200015,200019"
    );
}

#[test]
fn encode_bgen_with_every_key_in_fixed_order() {
    let opts = GenOpts {
        temperature: Some(0.7),
        top_p: Some(0.95),
        top_k: Some(40),
        min_p: Some(0.05),
        penalty_repeat: Some(1.1),
        penalty_freq: Some(0.2),
        penalty_present: Some(0.3),
        penalty_last_n: Some(128),
        seed: Some(42),
        images: vec!["/tmp/a b%.png".into()],
        pin: Some(1874),
        ckpt: Some(false),
        prefill: true,
        slot_read: true,
        hold: Some(Hold {
            budget: 512,
            token: 200019,
        }),
    };
    let cmd = Command::BGen {
        slot: 3,
        max_new: 4096,
        opts,
        ids: vec![200028, 200054],
    };
    assert_eq!(
        cmd.encode(),
        "BGEN 3 4096 temperature=0.7 top_p=0.95 top_k=40 min_p=0.05 penalty_repeat=1.1 \
         penalty_freq=0.2 penalty_present=0.3 penalty_last_n=128 seed=42 image=/tmp/a%20b%25.png \
         pin=1874 ckpt=0 prefill=1 slot_read=1 hold=512:200019 200028,200054"
    );
    assert_eq!(full_caps().check(&cmd), Ok(()));
}

#[test]
fn encode_has_no_newline() {
    let cmd = Command::Gen {
        max_new: 1,
        opts: GenOpts::default(),
        ids: vec![1],
    };
    assert!(!cmd.encode().contains('\n'));
}

#[test]
fn percent_encoding_escapes_only_what_the_engine_splits_on() {
    assert_eq!(percent_encode_path("/tmp/x.png"), "/tmp/x.png");
    assert_eq!(percent_encode_path("/a b/c%d"), "/a%20b/c%25d");
    assert_eq!(percent_encode_path("a\tb\nc"), "a%09b%0Ac");
    assert_eq!(percent_encode_path("/tmp/ñ.png"), "/tmp/ñ.png");
}

fn gen_with(opts: GenOpts) -> Command {
    Command::Gen {
        max_new: 8,
        opts,
        ids: vec![1, 2, 3],
    }
}

#[test]
fn gating_refuses_unadvertised_keys() {
    let caps = bare_caps();
    let cases: [(GenOpts, &str, &str); 5] = [
        (
            GenOpts {
                ckpt: Some(false),
                ..GenOpts::default()
            },
            "ckpt",
            "ckpt_key=1",
        ),
        (
            GenOpts {
                slot_read: true,
                ..GenOpts::default()
            },
            "slot_read",
            "slot_read=1",
        ),
        (
            GenOpts {
                pin: Some(10),
                ..GenOpts::default()
            },
            "pin",
            "shared_prefix=1",
        ),
        (
            GenOpts {
                images: vec!["/tmp/a.png".into()],
                ..GenOpts::default()
            },
            "image",
            "images=1",
        ),
        (
            GenOpts {
                hold: Some(Hold {
                    budget: 1,
                    token: 2,
                }),
                ..GenOpts::default()
            },
            "hold",
            "hold",
        ),
    ];
    for (opts, key, capability) in cases {
        let cmd = gen_with(opts);
        assert_eq!(
            cmd.encode_for(&caps),
            Err(ProtoError::Unsupported { key, capability }),
            "{key}"
        );
        assert!(cmd.encode_for(&full_caps()).is_ok(), "{key} on full caps");
    }
}

#[test]
fn gating_allows_plain_sampling_keys_on_any_engine() {
    let cmd = gen_with(GenOpts {
        temperature: Some(1.0),
        top_k: Some(64),
        seed: Some(1),
        prefill: true,
        ..GenOpts::default()
    });
    assert!(cmd.encode_for(&bare_caps()).is_ok());
}

#[test]
fn gating_checks_prompt_and_slots() {
    let caps = full_caps();
    assert_eq!(
        Command::Gen {
            max_new: 1,
            opts: GenOpts::default(),
            ids: vec![]
        }
        .encode_for(&caps),
        Err(ProtoError::EmptyPrompt)
    );
    let small = bare_caps();
    assert_eq!(
        Command::Gen {
            max_new: 1,
            opts: GenOpts::default(),
            ids: vec![1; 4096]
        }
        .encode_for(&small),
        Err(ProtoError::PromptTooLong {
            len: 4096,
            max_ctx: 4096
        })
    );
    assert!(
        Command::Gen {
            max_new: 1,
            opts: GenOpts::default(),
            ids: vec![1; 4095]
        }
        .encode_for(&small)
        .is_ok()
    );
    // batch_slots=4, not INFO parallel=64 (the engine maximum).
    assert_eq!(
        Command::BStop { slot: 4 }.encode_for(&caps),
        Err(ProtoError::SlotOutOfRange {
            slot: 4,
            parallel: 4
        })
    );
    assert!(Command::BStop { slot: 3 }.encode_for(&caps).is_ok());
    assert_eq!(
        Command::Bco {
            slot: 1,
            ids: vec![1]
        }
        .encode_for(&small),
        Err(ProtoError::SlotOutOfRange {
            slot: 1,
            parallel: 1
        })
    );
}

#[test]
fn gating_refuses_values_the_engine_would_misread() {
    let caps = full_caps();
    let nan = gen_with(GenOpts {
        temperature: Some(f32::NAN),
        ..GenOpts::default()
    });
    assert!(matches!(
        nan.encode_for(&caps),
        Err(ProtoError::InvalidValue {
            key: "temperature",
            ..
        })
    ));
    let pin0 = gen_with(GenOpts {
        pin: Some(0),
        ..GenOpts::default()
    });
    assert!(matches!(
        pin0.encode_for(&caps),
        Err(ProtoError::InvalidValue { key: "pin", .. })
    ));
}

#[test]
fn engine_info_accessors() {
    let caps = full_caps();
    assert_eq!(caps.info.engine(), Some("strata-inkling-0.1.73"));
    assert_eq!(caps.info.arch(), Some("inkling2_loop"));
    assert_eq!(caps.info.backend(), Some("cuda"));
    assert_eq!(caps.info.vocab(), Some(200058));
    assert_eq!(caps.info.batch_slots(), 4);
    assert_eq!(caps.info.image_pad(), Some(200054));
    assert!(caps.info.flag("ckpt_key"));
    assert!(!caps.info.flag("drafter"));
    assert_eq!(caps.ready.max_ctx, 131072);
    assert!(caps.ready.has("holdb"));
    assert_eq!(bare_caps().info.batch_slots(), 1);
}
