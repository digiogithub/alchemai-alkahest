//! Server-side stop strings (`stop` in the request), matched on the answer text.
//!
//! llama-server semantics: a stop string is searched in the generated text the client sees as
//! `content` (not in the reasoning, not in tool-call arguments); the reply ends right before the
//! first match, the stop string itself is not sent, and the finish reason is `stop`. The engine
//! is then told to stop (`STOP`, drained to its `DONE`).
//!
//! Streaming must not send the first half of a stop string that the next token completes, so
//! [`StopMatcher`] holds back the longest tail of the text that is a prefix of some stop string
//! (at most the longest stop string minus one byte), and releases it once the next piece shows
//! it is not a stop, or at the end of the reply.

/// Matches stop strings over a stream of content pieces.
#[derive(Debug, Clone, Default)]
pub struct StopMatcher {
    stops: Vec<String>,
    held: String,
    hit: bool,
}

/// What [`StopMatcher::push`] decided for one piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopStep {
    /// Text that can be sent now (may be empty).
    pub emit: String,
    /// A stop string matched: `emit` is the text before it and the reply is over.
    pub hit: bool,
}

impl StopMatcher {
    /// A matcher for `stops`; empty strings are ignored.
    pub fn new(stops: impl IntoIterator<Item = String>) -> Self {
        Self {
            stops: stops.into_iter().filter(|s| !s.is_empty()).collect(),
            held: String::new(),
            hit: false,
        }
    }

    /// Whether there is anything to match.
    pub fn is_active(&self) -> bool {
        !self.stops.is_empty()
    }

    /// Whether a stop string has matched.
    pub fn hit(&self) -> bool {
        self.hit
    }

    /// Feeds one content piece. After a hit everything is swallowed.
    pub fn push(&mut self, piece: &str) -> StopStep {
        if self.hit {
            return StopStep {
                emit: String::new(),
                hit: true,
            };
        }
        if self.stops.is_empty() {
            return StopStep {
                emit: piece.to_owned(),
                hit: false,
            };
        }
        let mut buf = std::mem::take(&mut self.held);
        buf.push_str(piece);
        if let Some(at) = self.first_match(&buf) {
            buf.truncate(at);
            self.hit = true;
            return StopStep {
                emit: buf,
                hit: true,
            };
        }
        let keep = self.partial_tail(&buf);
        self.held = buf.split_off(buf.len() - keep);
        StopStep {
            emit: buf,
            hit: false,
        }
    }

    /// The text held back, released at the end of the reply (or before a non-content piece,
    /// which ends the run of text a stop string could span). Empty after a hit.
    pub fn flush(&mut self) -> String {
        std::mem::take(&mut self.held)
    }

    /// Byte offset of the earliest stop string in `text`.
    fn first_match(&self, text: &str) -> Option<usize> {
        self.stops
            .iter()
            .filter_map(|s| text.find(s.as_str()))
            .min()
    }

    /// Length of the longest suffix of `text` that is a proper prefix of a stop string; always
    /// on a character boundary because the prefix is.
    fn partial_tail(&self, text: &str) -> usize {
        let mut best = 0;
        for stop in &self.stops {
            let max = (stop.len() - 1).min(text.len());
            for len in (best + 1..=max).rev() {
                let start = text.len() - len;
                if text.is_char_boundary(start)
                    && stop.is_char_boundary(len)
                    && stop.as_bytes().starts_with(&text.as_bytes()[start..])
                {
                    best = len;
                    break;
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(stops: &[&str], pieces: &[&str]) -> (String, bool) {
        let mut m = StopMatcher::new(stops.iter().map(|s| (*s).to_owned()));
        let mut out = String::new();
        for p in pieces {
            let step = m.push(p);
            out.push_str(&step.emit);
            if step.hit {
                return (out, true);
            }
        }
        out.push_str(&m.flush());
        (out, false)
    }

    #[test]
    fn no_stops_passes_everything() {
        let mut m = StopMatcher::new(Vec::new());
        assert!(!m.is_active());
        assert_eq!(m.push("abc").emit, "abc");
        assert_eq!(m.flush(), "");
    }

    #[test]
    fn stop_inside_one_piece_is_trimmed() {
        assert_eq!(
            run(&["END"], &["hello END world"]),
            ("hello ".to_owned(), true)
        );
    }

    #[test]
    fn stop_split_across_pieces_is_never_emitted() {
        let mut m = StopMatcher::new(["</done>".to_owned()]);
        let a = m.push("text </");
        assert_eq!(a.emit, "text ");
        assert!(!a.hit);
        let b = m.push("do");
        assert_eq!(b.emit, "");
        let c = m.push("ne> tail");
        assert_eq!(c.emit, "");
        assert!(c.hit && m.hit());
        assert_eq!(m.flush(), "");
        assert_eq!(m.push("more").emit, "");
    }

    #[test]
    fn a_false_start_is_released() {
        assert_eq!(
            run(&["STOP"], &["ST", "ART ", "and ", "S"]),
            ("START and S".to_owned(), false)
        );
    }

    #[test]
    fn earliest_of_several_stops_wins() {
        assert_eq!(run(&["b", "a"], &["xxab"]), ("xx".to_owned(), true));
        assert_eq!(run(&["", "zz"], &["az", "zb"]), ("a".to_owned(), true));
    }

    #[test]
    fn multibyte_text_keeps_char_boundaries() {
        assert_eq!(run(&["é!"], &["café", "!"]), ("caf".to_owned(), true));
        assert_eq!(run(&["日本"], &["日", "x"]), ("日x".to_owned(), false));
    }
}
