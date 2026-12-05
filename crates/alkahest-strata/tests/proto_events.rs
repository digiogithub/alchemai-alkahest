//! Event parsing, the line reader, and a never-panic sweep over arbitrary lines.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_strata::codec::EventReader;
use alkahest_strata::{Badm, Event, FinishReason, Image, Pp};

fn done(line: &str) -> alkahest_strata::DoneStats {
    match Event::parse(line) {
        Event::Done(d) => d,
        other => panic!("not DONE: {other:?}"),
    }
}

#[test]
fn parse_info_and_ready() {
    let Event::Info(info) =
        Event::parse("INFO engine=strata-inkling-0.1.74 arch=inkling2_loop images=1 junk")
    else {
        panic!()
    };
    assert_eq!(info.engine(), Some("strata-inkling-0.1.74"));
    assert!(info.flag("images"));
    assert_eq!(info.fields().len(), 3);

    let Event::Ready(r) = Event::parse("READY 131072 stop hold holdb") else {
        panic!()
    };
    assert_eq!(r.max_ctx, 131072);
    assert_eq!(r.caps, ["stop", "hold", "holdb"]);
    let Event::Ready(r) = Event::parse("READY 8192") else {
        panic!()
    };
    assert!(r.caps.is_empty());
    assert!(matches!(Event::parse("READY lots"), Event::Unknown(_)));
}

#[test]
fn parse_progress_lines() {
    assert_eq!(Event::parse("RESUME 3812"), Event::Resume(3812));
    assert_eq!(
        Event::parse("IMG 0 32 24 192"),
        Event::Img(Image {
            index: 0,
            grid_h: 32,
            grid_w: 24,
            tokens: 192
        })
    );
    assert_eq!(
        Event::parse("PP 2048 5120 812.3 2521.4"),
        Event::Pp(Pp {
            fed: 2048,
            total: 5120,
            ms: 812.3,
            tps: 2521.4
        })
    );
    // Strata's Python mock prints three fields.
    assert_eq!(
        Event::parse("PP 12 0 1.0"),
        Event::Pp(Pp {
            fed: 12,
            total: 0,
            ms: 1.0,
            tps: 0.0
        })
    );
}

#[test]
fn parse_tokens() {
    assert_eq!(Event::parse("T 200019"), Event::T(200019));
    assert_eq!(Event::parse("T 9906\r\n"), Event::T(9906));
    assert_eq!(Event::parse("BT 3 9906"), Event::Bt { slot: 3, id: 9906 });
    // GENERATE's tagged form is not used by this client.
    assert!(matches!(Event::parse("T req-1 5"), Event::Unknown(_)));
    assert!(matches!(Event::parse("T"), Event::Unknown(_)));
    assert!(matches!(Event::parse("T x"), Event::Unknown(_)));
}

#[test]
fn parse_done_with_eight_fields() {
    let d = done("DONE 412 5120 2031.0 9120.5 stop 233 301 3812");
    assert_eq!(d.generated, 412);
    assert_eq!(d.prompt_tokens, 5120);
    assert_eq!(d.prompt_ms, 2031.0);
    assert_eq!(d.decode_ms, 9120.5);
    assert_eq!(d.reason, FinishReason::Stop);
    assert_eq!(d.drafts_accepted, Some(233));
    assert_eq!(d.drafts_offered, Some(301));
    assert_eq!(d.reused, Some(3812));
    assert!(d.extra_positional.is_empty());
    assert!(d.extra.is_empty());
}

#[test]
fn parse_done_with_five_fields() {
    let d = done("DONE 3 12 1.0 1.0 length");
    assert_eq!(d.reason, FinishReason::Length);
    assert_eq!(d.drafts_accepted, None);
    assert_eq!(d.reused, None);
    assert!(matches!(
        Event::parse("DONE 3 12 1.0 1.0"),
        Event::Unknown(_)
    ));
}

#[test]
fn parse_done_with_nine_fields() {
    let d = done("DONE 10 20 1.5 2.5 cancel 0 0 5 77");
    assert_eq!(d.reason, FinishReason::Cancel);
    assert_eq!(d.reused, Some(5));
    assert_eq!(d.extra_positional, ["77"]);
    assert_eq!(d.hits(), Some(77));
    assert_eq!(d.lookups(), None);
}

#[test]
fn parse_done_with_sixteen_fields_and_key_values() {
    let d =
        done("DONE 1 2 3.0 4.0 hold 5 6 7 8 9 10 11 12.5 14 15 16 chunk=512 experts_streamed=3");
    assert_eq!(d.reason, FinishReason::Hold);
    assert_eq!(
        d.extra_positional,
        ["8", "9", "10", "11", "12.5", "14", "15", "16"]
    );
    assert_eq!(d.hits(), Some(8));
    assert_eq!(d.lookups(), Some(9));
    assert_eq!(d.prompt_read(), Some(14));
    assert_eq!(d.offloaded(), Some(15));
    assert_eq!(d.extra.get("chunk").map(String::as_str), Some("512"));
    assert_eq!(
        d.extra.get("experts_streamed").map(String::as_str),
        Some("3")
    );
}

#[test]
fn parse_done_drops_positional_fields_past_sixteen() {
    let d = done("DONE 1 2 3.0 4.0 stop 5 6 7 8 9 10 11 12 13 14 15 16 17 18 k=v");
    assert_eq!(d.extra_positional.len(), 16 - 8);
    assert_eq!(d.extra.len(), 1);
}

#[test]
fn parse_done_reasons() {
    for (word, reason) in [
        ("stop", FinishReason::Stop),
        ("length", FinishReason::Length),
        ("hold", FinishReason::Hold),
        ("cancel", FinishReason::Cancel),
        ("nonfinite", FinishReason::NonFinite),
        ("admit", FinishReason::Admit),
        ("weird", FinishReason::Other("weird".into())),
    ] {
        let d = done(&format!("DONE 0 1 0.0 0.0 {word} 0 0 0"));
        assert_eq!(d.reason, reason);
        assert_eq!(d.reason.as_str(), word);
    }
}

#[test]
fn parse_done_rejects_bad_numbers() {
    assert!(matches!(
        Event::parse("DONE x 1 0.0 0.0 stop"),
        Event::Unknown(_)
    ));
    assert!(matches!(
        Event::parse("DONE 1 1 nan 0.0 stop"),
        Event::Unknown(_)
    ));
    assert!(matches!(
        Event::parse("DONE 1 1 0.0 0.0 stop x 0 0"),
        Event::Unknown(_)
    ));
    // GENERATE's DONE carries a request id first.
    assert!(matches!(
        Event::parse("DONE req-1 1 2 0.0 0.0 stop 0 0 0"),
        Event::Unknown(_)
    ));
}

#[test]
fn parse_batch_lines() {
    assert_eq!(
        Event::parse("BADM 3 1"),
        Event::Badm(Badm {
            slot: 3,
            continues: true
        })
    );
    assert_eq!(
        Event::parse("BADM 3 0"),
        Event::Badm(Badm {
            slot: 3,
            continues: false
        })
    );
    let Event::BDone(b) = Event::parse("BDONE 3 412 stop 9120.5 read=2031.0 drafts=301:233") else {
        panic!()
    };
    assert_eq!(b.slot, 3);
    assert_eq!(b.generated, 412);
    assert_eq!(b.reason, FinishReason::Stop);
    assert_eq!(b.decode_ms, 9120.5);
    assert_eq!(b.read_ms(), Some(2031.0));
    assert_eq!(b.drafts(), Some((301, 233)));
    let Event::BDone(b) = Event::parse("BDONE 0 0 cancel") else {
        panic!()
    };
    assert_eq!(b.reason, FinishReason::Cancel);
    assert_eq!(b.decode_ms, 0.0);
    assert_eq!(b.drafts(), None);
    assert_eq!(
        Event::parse("BCOK 2 1874"),
        Event::Bcok { slot: 2, n: 1874 }
    );
}

#[test]
fn parse_probes() {
    let Event::Hello { ok, fields } = Event::parse(
        "HELLO ok engine=strata-inkling-0.1.74 arch=inkling2_loop backend=cuda max_ctx=131072 parallel=4",
    ) else {
        panic!()
    };
    assert!(ok);
    assert_eq!(fields.get("max_ctx").map(String::as_str), Some("131072"));
    let Event::Stats(s) = Event::parse(
        "STATS active_slots=1 max_slots=4 vram_experts=1784 ram_experts=1288 total_experts=3072 kv=fp8 expert_selections=100 expert_misses=7",
    ) else {
        panic!()
    };
    assert_eq!(s.get("kv").map(String::as_str), Some("fp8"));
    assert_eq!(s.get("expert_misses").map(String::as_str), Some("7"));
}

#[test]
fn parse_errors_and_unknown_lines() {
    assert_eq!(
        Event::parse("ERR unsupported key ckpt"),
        Event::Err("unsupported key ckpt".into())
    );
    assert_eq!(
        Event::parse("ERR fatal GPU error: illegal  address"),
        Event::Err("fatal GPU error: illegal  address".into())
    );
    assert_eq!(Event::parse("ERR"), Event::Err(String::new()));
    assert_eq!(Event::parse("VRAM 123"), Event::Unknown("VRAM 123".into()));
    assert_eq!(Event::parse(""), Event::Unknown(String::new()));
    assert_eq!(Event::parse("t 5"), Event::Unknown("t 5".into()));
}

/// Deterministic pseudo-random generator (xorshift), so the sweep needs no extra dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

#[test]
fn parser_never_panics_on_arbitrary_lines() {
    const VERBS: &[&str] = &[
        "INFO", "READY", "RESUME", "IMG", "PP", "T", "DONE", "BADM", "BT", "BDONE", "BCOK",
        "HELLO", "STATS", "ERR", "GEN", "", "X",
    ];
    const WORDS: &[&str] = &[
        "0",
        "1",
        "-1",
        "4294967296",
        "99999999999999999999",
        "1.5",
        "nan",
        "inf",
        "-0.0",
        "stop",
        "admit",
        "k=v",
        "=",
        "a=",
        "=b",
        "drafts=1:",
        "drafts=:2",
        "read=x",
        ":",
        ",",
        "1,2,3",
        "ñ",
        "\u{0}",
        "\t",
        "",
        " ",
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..50_000 {
        let mut line = rng.pick(VERBS).to_owned();
        let n = rng.next() % 20;
        for _ in 0..n {
            line.push_str(if rng.next().is_multiple_of(7) {
                "  "
            } else {
                " "
            });
            line.push_str(rng.pick(WORDS));
        }
        let _ = Event::parse(&line);
    }
    // Random bytes, decoded lossily as the reader does.
    for _ in 0..20_000 {
        let len = (rng.next() % 64) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = Event::parse(&String::from_utf8_lossy(&bytes));
    }
}

#[tokio::test]
async fn reader_frames_lines() {
    let input: &[u8] = b"T 1\r\nT 2\n\nERR \xff bad\nDONE 2 3 1.0 1.0 stop";
    let mut r = EventReader::new(input);
    assert_eq!(r.next_event().await.unwrap(), Some(Event::T(1)));
    assert_eq!(r.next_event().await.unwrap(), Some(Event::T(2)));
    assert_eq!(
        r.next_event().await.unwrap(),
        Some(Event::Unknown(String::new()))
    );
    assert_eq!(
        r.next_event().await.unwrap(),
        Some(Event::Err("\u{fffd} bad".into()))
    );
    assert!(matches!(
        r.next_event().await.unwrap(),
        Some(Event::Done(_))
    ));
    assert_eq!(r.next_event().await.unwrap(), None);
}

#[tokio::test]
async fn reader_truncates_overlong_lines_and_keeps_framing() {
    let mut input = vec![b'x'; 10_000];
    input.extend_from_slice(b"\nT 7\n");
    let mut r = EventReader::with_max_line(&input[..], 100);
    let first = r.next_line().await.unwrap().unwrap();
    assert_eq!(first.len(), 100);
    assert_eq!(r.next_event().await.unwrap(), Some(Event::T(7)));
}
