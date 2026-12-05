//! Tokenizer checks. The real-file tests need `ALKAHEST_STRATA_TOKENIZER` (the 9.3 MB
//! `tokenizer.hf.json` exported by `strata-inkling --export-tokenizer`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use alkahest_strata_front::special::{self, ChannelTag};
use alkahest_strata_front::{FrontError, InklingTokenizer};

fn real() -> Option<InklingTokenizer> {
    match std::env::var("ALKAHEST_STRATA_TOKENIZER") {
        Ok(path) if !path.is_empty() => Some(InklingTokenizer::from_file(path).unwrap()),
        _ => {
            println!("note: ALKAHEST_STRATA_TOKENIZER not set; skipped");
            None
        }
    }
}

#[test]
fn a_tokenizer_without_the_inkling_specials_is_refused() {
    let json = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],
        "normalizer":null,"pre_tokenizer":null,"post_processor":null,"decoder":null,
        "model":{"type":"BPE","dropout":null,"unk_token":null,"continuing_subword_prefix":null,
        "end_of_word_suffix":null,"fuse_unk":false,"byte_fallback":false,"vocab":{"a":0},"merges":[]}}"#;
    match InklingTokenizer::from_bytes(json.as_bytes()) {
        Err(FrontError::NotInkling(msg)) => assert!(msg.contains("missing"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        InklingTokenizer::from_bytes(b"not json"),
        Err(FrontError::Tokenizer(_))
    ));
}

#[test]
fn the_exported_file_has_the_documented_ids() {
    let Some(tok) = real() else { return };
    assert_eq!(tok.vocab_size(), special::VOCAB_SIZE);
    assert_eq!(
        tok.token_to_id(special::BEGIN_OF_TEXT),
        Some(special::BOS_ID)
    );
    assert_eq!(
        tok.token_to_id(special::CONTENT_MODEL_END_SAMPLING),
        Some(special::EOS_ID)
    );
    assert_eq!(tok.token_to_id(special::ENDOFTEXT), Some(special::PAD_ID));
    assert_eq!(
        tok.token_to_id(special::IMAGE_PAD),
        Some(special::IMAGE_PAD_ID)
    );
    for tag in ChannelTag::ALL {
        assert_eq!(tok.token_to_id(tag.text()), Some(tag.id()), "{tag:?}");
        assert!(tok.is_special(tag.id()));
    }
    let texts = tok.special_texts();
    assert_eq!(texts.len(), 60);
    assert!(texts.windows(2).all(|w| w[0].len() >= w[1].len()));
}

#[test]
fn encode_parses_specials_only_when_asked_and_decodes_back() {
    let Some(tok) = real() else { return };
    let text = "<|message_user|><|content_text|>Hello, wörld! 12345 \n\n  code();<|end_message|>";
    let parsed = tok.encode(text, true).unwrap();
    assert_eq!(parsed[..2], [200_000, 200_004]);
    assert_eq!(parsed.last(), Some(&200_010));
    let plain = tok.encode(text, false).unwrap();
    assert!(plain.iter().all(|id| !tok.is_special(*id)));
    assert_eq!(tok.decode(&parsed).unwrap(), text);
    assert_eq!(tok.decode(&plain).unwrap(), text);
    // No BOS is added.
    assert_ne!(parsed[0], special::BOS_ID);
    // Streaming decode equals a whole decode.
    let mut d = tok.detokenizer();
    let mut streamed = String::new();
    for id in &plain {
        streamed.push_str(&d.push(*id).unwrap());
    }
    streamed.push_str(&d.flush());
    assert_eq!(streamed, text);
    assert!(matches!(
        tok.token_bytes(999_999),
        Err(FrontError::UnknownTokenId(999_999))
    ));
}
