//! `EngineProcess` against the `strata-mock-engine` binary.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use alkahest_strata::{
    ClientError, Command, EngineProcess, Event, FinishReason, GenOpts, ProtoError, SpawnConfig,
    StderrTarget,
};

const MOCK: &str = env!("CARGO_BIN_EXE_strata-mock-engine");

fn mock(args: &[&str]) -> SpawnConfig {
    SpawnConfig::new(MOCK)
        .arg("--serve")
        .args(args.iter().copied())
        .stderr(StderrTarget::Null)
        .ready_timeout(Duration::from_secs(10))
        .drain_timeout(Duration::from_secs(10))
}

async fn start(args: &[&str]) -> EngineProcess {
    EngineProcess::spawn(mock(args)).await.unwrap()
}

#[tokio::test]
async fn readiness_reads_info_and_ready() {
    let eng = start(&["--max-context", "8192", "--parallel", "4"]).await;
    let caps = eng.capabilities();
    assert_eq!(caps.ready.max_ctx, 8192);
    assert!(caps.ready.has("stop"));
    assert_eq!(caps.info.engine(), Some("strata-inkling-mock"));
    assert_eq!(caps.info.batch_slots(), 4);
    assert!(caps.info.flag("ckpt_key"));
    assert!(eng.id().is_some());
    let status = eng.shutdown(Duration::from_secs(5)).await.unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn probes_answer() {
    let mut eng = start(&[]).await;
    eng.send(&Command::Hello).await.unwrap();
    let Event::Hello { ok, fields } = eng.next_event().await.unwrap() else {
        panic!()
    };
    assert!(ok);
    assert_eq!(fields.get("max_ctx").map(String::as_str), Some("32768"));
    eng.send(&Command::Stats).await.unwrap();
    assert!(matches!(eng.next_event().await.unwrap(), Event::Stats(_)));
    eng.send(&Command::Bco {
        slot: 0,
        ids: vec![1, 2, 3],
    })
    .await
    .unwrap();
    assert_eq!(
        eng.next_event().await.unwrap(),
        Event::Bcok { slot: 0, n: 3 }
    );
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn solo_generate_collects_tokens_and_done() {
    let mut eng = start(&["--resume", "2"]).await;
    let opts = GenOpts {
        temperature: Some(1.0),
        seed: Some(7),
        ..GenOpts::default()
    };
    let g = eng
        .generate(3, opts, vec![10, 11, 12, 13, 14])
        .await
        .unwrap();
    assert_eq!(g.tokens, [14, 13, 12]);
    assert_eq!(g.resume, Some(2));
    assert_eq!(g.last_progress.unwrap().total, 5);
    assert_eq!(g.done.generated, 3);
    assert_eq!(g.done.prompt_tokens, 5);
    assert_eq!(g.done.reason, FinishReason::Length);
    assert_eq!(g.done.reused, Some(2));
    assert!(!g.cancelled);

    // The pipe is clean for the next request; this one runs the reversed prompt out.
    let g = eng
        .generate(10, GenOpts::default(), vec![1, 2])
        .await
        .unwrap();
    assert_eq!(g.tokens, [2, 1]);
    assert_eq!(g.done.reason, FinishReason::Stop);
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn generate_with_streams_events() {
    let mut eng = start(&[]).await;
    let mut seen = Vec::new();
    let g = eng
        .generate_with(
            2,
            GenOpts::default(),
            vec![1, 2, 3],
            std::future::pending(),
            |ev| seen.push(ev.clone()),
        )
        .await
        .unwrap();
    assert!(matches!(seen.first(), Some(Event::Pp(_))));
    assert_eq!(&seen[1..3], &[Event::T(3), Event::T(2)]);
    assert!(matches!(seen.last(), Some(Event::Done(_))));
    assert_eq!(g.tokens, [3, 2]);
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn cancel_drains_to_done_cancel() {
    let mut eng = start(&["--token-delay-ms", "20"]).await;
    let ids: Vec<i32> = (1..=500).collect();
    let cancel = tokio::time::sleep(Duration::from_millis(150));
    let g = eng
        .generate_with(500, GenOpts::default(), ids, cancel, |_| {})
        .await
        .unwrap();
    assert!(g.cancelled);
    assert_eq!(g.done.reason, FinishReason::Cancel);
    assert!(g.tokens.len() < 500, "{} tokens", g.tokens.len());
    assert_eq!(g.done.generated as usize, g.tokens.len());

    // After the drain the engine takes a new request normally.
    let g = eng
        .generate(1, GenOpts::default(), vec![5, 6])
        .await
        .unwrap();
    assert_eq!(g.tokens, [6]);
    assert_eq!(g.done.reason, FinishReason::Length);
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn unsupported_key_is_refused_by_gate_and_by_engine() {
    // An engine that does not advertise checkpoints.
    let mut eng = start(&["--info", "ckpt_key=0"]).await;
    let opts = GenOpts {
        ckpt: Some(false),
        ..GenOpts::default()
    };
    let err = eng.generate(4, opts.clone(), vec![1, 2]).await.unwrap_err();
    assert!(matches!(
        err,
        ClientError::Proto(ProtoError::Unsupported { key: "ckpt", .. })
    ));

    // Bypassing the gate, the engine answers like the real one.
    eng.send_unchecked(&Command::Gen {
        max_new: 4,
        opts,
        ids: vec![1, 2],
    })
    .await
    .unwrap();
    assert_eq!(
        eng.next_event().await.unwrap(),
        Event::Err("unsupported key ckpt".into())
    );

    // The engine keeps serving.
    let g = eng.generate(1, GenOpts::default(), vec![3]).await.unwrap();
    assert_eq!(g.tokens, [3]);
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn engine_err_ends_the_request() {
    // One image key but no image placeholder token: the engine rejects the request.
    let mut eng = start(&[]).await;
    let opts = GenOpts {
        images: vec!["/tmp/a.png".into()],
        ..GenOpts::default()
    };
    let err = eng.generate(4, opts, vec![1, 2]).await.unwrap_err();
    match err {
        ClientError::Engine(text) => assert!(text.starts_with("image:"), "{text}"),
        other => panic!("unexpected {other:?}"),
    }
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn engine_crash_mid_generation_surfaces_an_error() {
    let mut eng = start(&["--crash-after-tokens", "2"]).await;
    let err = eng
        .generate(10, GenOpts::default(), vec![1, 2, 3, 4, 5])
        .await
        .unwrap_err();
    match err {
        ClientError::EngineExited { status } => {
            assert_eq!(status.and_then(|s| s.code()), Some(70));
        }
        other => panic!("unexpected {other:?}"),
    }
    // Further writes fail cleanly as well.
    let again = eng.send(&Command::Hello).await;
    assert!(again.is_err() || eng.next_event().await.is_err());
}

#[tokio::test]
async fn fatal_err_line_surfaces_as_engine_error() {
    let mut eng = start(&["--crash-after-tokens", "1", "--crash-err"]).await;
    let err = eng
        .generate(10, GenOpts::default(), vec![1, 2, 3])
        .await
        .unwrap_err();
    match err {
        ClientError::Engine(text) => assert!(text.starts_with("fatal GPU error"), "{text}"),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn exit_before_ready_is_reported() {
    let err = EngineProcess::spawn(mock(&["--crash-on-start"]))
        .await
        .unwrap_err();
    match err {
        ClientError::ExitedBeforeReady { status, .. } => {
            assert_eq!(status.and_then(|s| s.code()), Some(3));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn missing_ready_times_out() {
    let cfg = mock(&["--no-ready"]).ready_timeout(Duration::from_millis(300));
    let err = EngineProcess::spawn(cfg).await.unwrap_err();
    assert!(matches!(err, ClientError::ReadyTimeout(_)), "{err:?}");
}

#[tokio::test]
async fn spawn_failure_is_reported() {
    let cfg = SpawnConfig::new("/nonexistent/strata-inkling");
    let err = EngineProcess::spawn(cfg).await.unwrap_err();
    assert!(matches!(err, ClientError::Spawn { .. }), "{err:?}");
}

#[tokio::test]
async fn shutdown_during_generation_stops_the_engine() {
    let mut eng = start(&["--token-delay-ms", "50"]).await;
    eng.send(&Command::Gen {
        max_new: 1000,
        opts: GenOpts::default(),
        ids: (1..=1000).collect(),
    })
    .await
    .unwrap();
    // Let it start streaming, then unload.
    loop {
        if let Event::T(_) = eng.next_event().await.unwrap() {
            break;
        }
    }
    let status = eng.shutdown(Duration::from_secs(5)).await.unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn shutdown_kills_an_engine_that_ignores_quit() {
    // A 3 s decode step keeps the mock from reading QUIT in time, so shutdown must kill it.
    let mut eng = start(&["--token-delay-ms", "3000"]).await;
    eng.send(&Command::Gen {
        max_new: 10,
        opts: GenOpts::default(),
        ids: vec![1, 2, 3],
    })
    .await
    .unwrap();
    // PP is printed when the request starts; the decode step (and its sleep) follows.
    assert!(matches!(eng.next_event().await.unwrap(), Event::Pp(_)));
    let t0 = std::time::Instant::now();
    let status = eng.shutdown(Duration::from_millis(200)).await.unwrap();
    let took = t0.elapsed();
    assert!(!status.success(), "engine exited on its own: {status}");
    assert!(
        took >= Duration::from_millis(200) && took < Duration::from_secs(2),
        "{took:?}"
    );
}

#[tokio::test]
async fn batch_generation_events() {
    let mut eng = start(&["--parallel", "2"]).await;
    eng.send(&Command::BGen {
        slot: 1,
        max_new: 3,
        opts: GenOpts {
            slot_read: true,
            ..GenOpts::default()
        },
        ids: vec![7, 8, 9],
    })
    .await
    .unwrap();
    let mut events = Vec::new();
    loop {
        let ev = eng.next_event().await.unwrap();
        let end = matches!(ev, Event::BDone(_));
        events.push(ev);
        if end {
            break;
        }
    }
    let Event::Done(admit) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(admit.reason, FinishReason::Admit);
    assert!(matches!(
        events[1],
        Event::Badm(alkahest_strata::Badm {
            slot: 1,
            continues: true
        })
    ));
    let bt: Vec<i32> = events
        .iter()
        .filter_map(|e| match e {
            Event::Bt { slot: 1, id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(bt, [9, 8, 7]);
    let Some(Event::BDone(b)) = events.last() else {
        panic!()
    };
    assert_eq!((b.slot, b.generated), (1, 3));
    assert_eq!(b.reason, FinishReason::Stop);
    assert_eq!(b.read_ms(), Some(1.0));

    // Slot 2 does not exist on a two-slot engine.
    let err = eng.send(&Command::BStop { slot: 2 }).await.unwrap_err();
    assert!(matches!(
        err,
        ClientError::Proto(ProtoError::SlotOutOfRange { .. })
    ));
    eng.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn stderr_goes_to_the_log_file() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("engine.log");
    let cfg = mock(&["--crash-on-start"]).stderr(StderrTarget::File(log.clone()));
    let _ = EngineProcess::spawn(cfg).await.unwrap_err();
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("simulated start-up failure"), "{text}");
}
