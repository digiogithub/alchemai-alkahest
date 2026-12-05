//! Line framing over async byte streams.
//!
//! The reader is hand-rolled instead of `AsyncBufReadExt::lines` for two reasons: a line longer
//! than a bound must not grow memory without limit (the engine's lines are at most 1024 bytes;
//! anything far longer is a fault), and invalid UTF-8 must not abort the stream (it is decoded
//! lossily and normally lands in [`Event::Unknown`] or an `ERR` text).

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::proto::{Command, Event};

/// Default bound on one output line. The engine's buffer is 1024 bytes; the margin covers
/// future growth without letting a runaway writer exhaust memory.
pub const DEFAULT_MAX_LINE: usize = 64 * 1024;

/// Reads `\n`-terminated lines and parses them into [`Event`]s.
#[derive(Debug)]
pub struct EventReader<R> {
    inner: R,
    buf: Vec<u8>,
    max_line: usize,
}

impl<R: AsyncBufRead + Unpin> EventReader<R> {
    /// Wraps a buffered reader with [`DEFAULT_MAX_LINE`].
    pub fn new(inner: R) -> Self {
        Self::with_max_line(inner, DEFAULT_MAX_LINE)
    }

    /// Wraps a buffered reader; longer lines are truncated to `max_line` bytes (the rest of the
    /// line is read and discarded so framing stays intact).
    pub fn with_max_line(inner: R, max_line: usize) -> Self {
        Self {
            inner,
            buf: Vec::new(),
            max_line: max_line.max(1),
        }
    }

    /// The next raw line without its terminator, or `None` at end of stream. A final line
    /// without `\n` is still returned.
    pub async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        self.buf.clear();
        let mut saw_any = false;
        loop {
            let chunk = self.inner.fill_buf().await?;
            if chunk.is_empty() {
                break;
            }
            saw_any = true;
            let (take, done) = match chunk.iter().position(|&b| b == b'\n') {
                Some(i) => (i + 1, true),
                None => (chunk.len(), false),
            };
            let room = self.max_line.saturating_sub(self.buf.len());
            let content = if done { take - 1 } else { take };
            self.buf.extend_from_slice(&chunk[..content.min(room)]);
            self.inner.consume(take);
            if done {
                break;
            }
        }
        if !saw_any {
            return Ok(None);
        }
        while self.buf.last() == Some(&b'\r') {
            self.buf.pop();
        }
        Ok(Some(String::from_utf8_lossy(&self.buf).into_owned()))
    }

    /// The next parsed event, or `None` at end of stream.
    pub async fn next_event(&mut self) -> std::io::Result<Option<Event>> {
        Ok(self.next_line().await?.map(|l| Event::parse(&l)))
    }
}

/// Writes one already-encoded line plus `\n` and flushes, so the engine sees it at once.
pub async fn write_line<W: AsyncWrite + Unpin>(w: &mut W, line: &str) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(line.len() + 1);
    bytes.extend_from_slice(line.as_bytes());
    bytes.push(b'\n');
    w.write_all(&bytes).await?;
    w.flush().await
}

/// Encodes `cmd` (ungated) and writes it as one line.
pub async fn write_command<W: AsyncWrite + Unpin>(w: &mut W, cmd: &Command) -> std::io::Result<()> {
    write_line(w, &cmd.encode()).await
}
