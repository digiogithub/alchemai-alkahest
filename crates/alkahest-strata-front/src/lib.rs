//! Pure front pieces for serving Inkling 2 Mini through the Strata engine (`strata-inkling`).
//!
//! The Strata engine speaks token ids over stdio; everything between an OpenAI-style chat
//! request and those ids is front work that Strata does in Python (`terminal/serve/`). This crate
//! is the Rust port of that work for Inkling 2 Mini only, with no process, network or async code
//! (story ALK-US-0154, ADR 0009):
//!
//! - [`tokenizer`]: `tokenizer.hf.json` through the `tokenizers` crate; prompt encoding with
//!   special tokens recognised only where the template wrote them; a streaming UTF-8-safe
//!   detokenizer.
//! - [`template`]: the model's Jinja chat template rendered with MiniJinja the way transformers
//!   and Strata render it (Python `tojson`, `raise_exception`, `{% generation %}`).
//! - [`prompt`]: thinking levels, message preparation, prompt finishing and the whole request to
//!   prompt path ([`render_prompt`]).
//! - [`dialect`]: generated token ids to reasoning, text, tool calls and turn ends.
//!
//! Behaviour is ported from Strata (MIT, copyright 2026 Niko1221 and the Strata contributors,
//! <https://github.com/Niko1221/Strata>, `main` at `f73230dbd`); each module names the Python
//! functions it follows.
//!
//! ```no_run
//! use alkahest_strata_front::{ChatTemplate, InklingTokenizer, Json, PromptOptions, PromptRequest};
//!
//! # fn main() -> alkahest_strata_front::Result<()> {
//! let tok = InklingTokenizer::from_file("tokenizer.hf.json")?;
//! let template = ChatTemplate::from_file("chat_template.jinja")?;
//! let messages = vec![Json::parse(r#"{"role": "user", "content": "Hi"}"#).unwrap_or_default()];
//! let opts = PromptOptions { literal_tags: tok.special_texts(), ..PromptOptions::default() };
//! let prompt = alkahest_strata_front::render_prompt(
//!     &template,
//!     &PromptRequest { messages: &messages, ..PromptRequest::default() },
//!     &opts,
//! )?;
//! let ids = tok.encode_prompt(&prompt)?;
//! # let _ = ids;
//! # Ok(())
//! # }
//! ```

pub mod dialect;
pub mod error;
pub mod json;
pub mod prompt;
pub mod special;
pub mod template;
pub mod tokenizer;

pub use dialect::{
    DialectEvent, InklingDialect, InklingStream, MessageKind, ToolBody, ToolCall, ToolChannel,
    parse_tool_body,
};
pub use error::{FrontError, Result};
pub use json::Json;
pub use prompt::{
    Effort, EffortWord, PromptOptions, PromptRequest, RenderedPrompt, effort_of, finish_prompt,
    forced_call_opener, normalize_effort, prepare_messages, render_prompt,
};
pub use special::{BOS_ID, ChannelTag, EOS_ID, IMAGE_PAD_ID, PAD_ID, VOCAB_SIZE};
pub use template::ChatTemplate;
pub use tokenizer::{Detokenizer, InklingTokenizer, Utf8Stream};

impl InklingTokenizer {
    /// Encode a rendered prompt: the template's special tokens as tokens, literal spans and
    /// everything else as byte-level BPE text. No BOS is prepended.
    pub fn encode_prompt(&self, prompt: &RenderedPrompt) -> Result<Vec<u32>> {
        self.encode_with_literals(&prompt.text, &prompt.literal_spans)
    }
}
