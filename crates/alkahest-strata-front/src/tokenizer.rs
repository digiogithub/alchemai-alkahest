//! Inkling 2 Mini's tokenizer: prompt encoding and streaming decoding.
//!
//! The tokenizer is the Hugging Face `tokenizer.hf.json` that `strata-inkling --export-tokenizer`
//! writes (o200k byte-level BPE with a regex pre-tokenizer and 60 added special tokens), loaded
//! with the `tokenizers` crate. Behaviour ported from Strata's `tools/strata_tokenizer.py`
//! (`encode(..., parse_special=True, plain=...)`, `token_bytes`) and `serve/server_parts/core.py`
//! `Detokenizer` (MIT, copyright 2026 Niko1221 and the Strata contributors,
//! <https://github.com/Niko1221/Strata>):
//!
//! - a special token's text is one token where the template wrote it, and ordinary text where
//!   it sits inside a literal span (text that came from a message, see
//!   [`crate::prompt::RenderedPrompt::literal_spans`]); everything between two special tokens is
//!   one run of byte-level BPE;
//! - no BOS is prepended (`add_bos_token: false`);
//! - decoding goes through token bytes and an incremental UTF-8 decoder that holds a character
//!   split across tokens and replaces invalid bytes with U+FFFD.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use crate::error::{FrontError, Result};
use crate::special;

/// Inkling 2 Mini's tokenizer.
#[derive(Debug)]
pub struct InklingTokenizer {
    /// Encodes plain runs: special tokens are not split out (`encode_special_tokens`).
    inner: tokenizers::Tokenizer,
    /// Added (special) token texts, longest first.
    specials: Vec<(String, u32)>,
    /// First characters of the special texts: the only places a special can start.
    special_starts: HashSet<char>,
    /// Ids of the added tokens and their text.
    added: HashMap<u32, String>,
    /// GPT-2 byte-level alphabet: char back to byte.
    unbyte: HashMap<char, u8>,
    vocab_size: usize,
}

impl InklingTokenizer {
    /// Load `tokenizer.hf.json` and check that it is Inkling 2 Mini's (every id in
    /// [`special::KNOWN`] and the vocabulary size).
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|source| FrontError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::from_bytes(&bytes)
    }

    /// Load from the bytes of `tokenizer.hf.json`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut inner = tokenizers::Tokenizer::from_bytes(bytes)
            .map_err(|e| FrontError::Tokenizer(e.to_string()))?;
        inner.set_encode_special_tokens(true);
        for (text, id) in special::KNOWN {
            match inner.token_to_id(text) {
                Some(got) if got == *id => {}
                Some(got) => {
                    return Err(FrontError::NotInkling(format!(
                        "{text} has id {got}, expected {id}"
                    )));
                }
                None => return Err(FrontError::NotInkling(format!("{text} is missing"))),
            }
        }
        let vocab_size = inner.get_vocab_size(true);
        if vocab_size != special::VOCAB_SIZE {
            return Err(FrontError::NotInkling(format!(
                "vocabulary of {vocab_size} tokens, expected {}",
                special::VOCAB_SIZE
            )));
        }
        let added: HashMap<u32, String> = inner
            .get_added_tokens_decoder()
            .into_iter()
            .map(|(id, tok)| (id, tok.content))
            .collect();
        let mut specials: Vec<(String, u32)> =
            added.iter().map(|(id, text)| (text.clone(), *id)).collect();
        specials.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        let special_starts = specials
            .iter()
            .filter_map(|(t, _)| t.chars().next())
            .collect();
        Ok(InklingTokenizer {
            inner,
            specials,
            special_starts,
            added,
            unbyte: byte_level_inverse(),
            vocab_size,
        })
    }

    /// Vocabulary size, added tokens included.
    pub fn vocab_size(&self) -> usize {
        self.vocab_size
    }

    /// The texts of all special (added) tokens, longest first: the literals that stay text
    /// inside a message ([`crate::prompt::PromptOptions::literal_tags`]).
    pub fn special_texts(&self) -> Vec<String> {
        self.specials.iter().map(|(t, _)| t.clone()).collect()
    }

    /// The id of a token text (a special token's text or a byte-level vocabulary entry).
    pub fn token_to_id(&self, text: &str) -> Option<u32> {
        self.inner.token_to_id(text)
    }

    /// Whether `id` is an added (special) token.
    pub fn is_special(&self, id: u32) -> bool {
        self.added.contains_key(&id)
    }

    /// Encode text. With `parse_special` every special token text is one token; without it the
    /// whole text is ordinary BPE text.
    pub fn encode(&self, text: &str, parse_special: bool) -> Result<Vec<u32>> {
        if parse_special {
            self.encode_with_literals(text, &[])
        } else {
            self.encode_plain(text)
        }
    }

    /// Encode a rendered prompt: special token texts are tokens except where they start inside
    /// one of `literal_spans` (byte ranges of `text`), where they are ordinary text BPE-encoded
    /// together with the text around them.
    pub fn encode_with_literals(
        &self,
        text: &str,
        literal_spans: &[Range<usize>],
    ) -> Result<Vec<u32>> {
        let mut spans: Vec<&Range<usize>> = literal_spans.iter().collect();
        spans.sort_by_key(|r| r.start);
        let mut out = Vec::new();
        let mut run_start = 0;
        let mut pos = 0;
        let mut span_i = 0;
        let mut plain_end = 0;
        while pos < text.len() {
            let Some(c) = text[pos..].chars().next() else {
                break;
            };
            if self.special_starts.contains(&c)
                && let Some((tok, id)) = self.special_at(&text[pos..])
            {
                while span_i < spans.len() && spans[span_i].start <= pos {
                    plain_end = plain_end.max(spans[span_i].end);
                    span_i += 1;
                }
                let end = pos + tok.len();
                if pos >= plain_end {
                    if pos > run_start {
                        out.extend(self.encode_plain(&text[run_start..pos])?);
                    }
                    out.push(id);
                    run_start = end;
                }
                // Like a regex scan: the next match is looked for after this one.
                pos = end;
                continue;
            }
            pos += c.len_utf8();
        }
        if run_start < text.len() {
            out.extend(self.encode_plain(&text[run_start..])?);
        }
        Ok(out)
    }

    /// The longest special token text `s` starts with.
    fn special_at(&self, s: &str) -> Option<(&str, u32)> {
        self.specials
            .iter()
            .find(|(t, _)| s.starts_with(t.as_str()))
            .map(|(t, id)| (t.as_str(), *id))
    }

    /// Byte-level BPE of `text` with no special token recognised.
    fn encode_plain(&self, text: &str) -> Result<Vec<u32>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let enc = self
            .inner
            .encode_fast(text, false)
            .map_err(|e| FrontError::Tokenizer(e.to_string()))?;
        Ok(enc.get_ids().to_vec())
    }

    /// The raw bytes of one token. A multi-byte character may be split across tokens.
    pub fn token_bytes(&self, id: u32) -> Result<Cow<'_, [u8]>> {
        if let Some(text) = self.added.get(&id) {
            return Ok(Cow::Borrowed(text.as_bytes()));
        }
        let tok = self
            .inner
            .id_to_token(id)
            .ok_or(FrontError::UnknownTokenId(id))?;
        let mut out = Vec::with_capacity(tok.len());
        for c in tok.chars() {
            match self.unbyte.get(&c) {
                Some(b) => out.push(*b),
                None => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        Ok(Cow::Owned(out))
    }

    /// Decode ids to text; invalid UTF-8 becomes U+FFFD (Python's `errors="replace"`).
    pub fn decode(&self, ids: &[u32]) -> Result<String> {
        let mut bytes = Vec::new();
        for id in ids {
            bytes.extend_from_slice(&self.token_bytes(*id)?);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A streaming decoder over this tokenizer.
    pub fn detokenizer(&self) -> Detokenizer<'_> {
        Detokenizer {
            tok: self,
            utf8: Utf8Stream::default(),
        }
    }
}

/// GPT-2's byte-to-unicode table, inverted: printable Latin-1 bytes are their own character,
/// the other 68 bytes map to U+0100 onwards in byte order.
fn byte_level_inverse() -> HashMap<char, u8> {
    let mut map = HashMap::with_capacity(256);
    let mut next = 0u32;
    for b in 0u8..=255 {
        let printable = matches!(b, b'!'..=b'~' | 0xA1..=0xAC | 0xAE..=0xFF);
        let c = if printable {
            char::from(b)
        } else {
            let c = char::from_u32(256 + next).unwrap_or(char::REPLACEMENT_CHARACTER);
            next += 1;
            c
        };
        map.insert(c, b);
    }
    map
}

/// Incremental UTF-8 decoding with replacement (Python's incremental decoder with
/// `errors="replace"`): complete characters come out as soon as their last byte arrives,
/// an incomplete trailing sequence is held, each invalid sequence becomes one U+FFFD.
#[derive(Debug, Default, Clone)]
pub struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    /// Feed bytes; returns the text completed by them.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        let mut start = 0;
        loop {
            match std::str::from_utf8(&self.pending[start..]) {
                Ok(s) => {
                    out.push_str(s);
                    start = self.pending.len();
                    break;
                }
                Err(e) => {
                    let valid = start + e.valid_up_to();
                    // `valid_up_to` marks a valid prefix: the lossy conversion copies it as is.
                    out.push_str(&String::from_utf8_lossy(&self.pending[start..valid]));
                    match e.error_len() {
                        Some(n) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            start = valid + n;
                        }
                        None => {
                            start = valid;
                            break;
                        }
                    }
                }
            }
        }
        self.pending.drain(..start);
        out
    }

    /// Whether the first bytes of a character are held.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// End of stream: held bytes become U+FFFD.
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            String::new()
        } else {
            self.pending.clear();
            char::REPLACEMENT_CHARACTER.to_string()
        }
    }
}

/// Streaming detokenizer: token ids in, complete UTF-8 text out.
#[derive(Debug)]
pub struct Detokenizer<'a> {
    tok: &'a InklingTokenizer,
    utf8: Utf8Stream,
}

impl Detokenizer<'_> {
    /// The text one more token completes (empty while a character is split across tokens).
    pub fn push(&mut self, id: u32) -> Result<String> {
        let bytes = self.tok.token_bytes(id)?;
        Ok(self.utf8.push(&bytes))
    }

    /// Whether a character split across tokens is held.
    pub fn has_pending(&self) -> bool {
        self.utf8.has_pending()
    }

    /// End of stream (or a special token about to be handled on its own): held bytes become
    /// U+FFFD.
    pub fn flush(&mut self) -> String {
        self.utf8.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_level_table_is_a_bijection() {
        let inv = byte_level_inverse();
        assert_eq!(inv.len(), 256);
        assert_eq!(inv.get(&'Ġ'), Some(&b' '));
        assert_eq!(inv.get(&'Ċ'), Some(&b'\n'));
        assert_eq!(inv.get(&'a'), Some(&b'a'));
    }

    #[test]
    fn utf8_stream_holds_split_characters_and_replaces_invalid_bytes() {
        let mut s = Utf8Stream::default();
        let euro = "€".as_bytes();
        assert_eq!(s.push(&euro[..1]), "");
        assert!(s.has_pending());
        assert_eq!(s.push(&euro[1..2]), "");
        assert_eq!(s.push(&[euro[2], b'x']), "€x");
        assert!(!s.has_pending());
        assert_eq!(s.push(&[0xff, b'a']), "\u{fffd}a");
        assert_eq!(s.push(&[0xe2, 0x82]), "");
        assert_eq!(s.push(b"b"), "\u{fffd}b");
        assert_eq!(s.push(&[0xf0]), "");
        assert_eq!(s.finish(), "\u{fffd}");
        assert_eq!(s.finish(), "");
    }
}
