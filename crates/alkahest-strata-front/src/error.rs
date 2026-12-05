//! Errors of the Inkling front.

use std::path::PathBuf;

/// Everything the front can fail with.
#[derive(Debug, thiserror::Error)]
pub enum FrontError {
    /// A file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The `tokenizers` crate refused the tokenizer file or an encode.
    #[error("tokenizer: {0}")]
    Tokenizer(String),
    /// The tokenizer file loads but is not Inkling 2 Mini's (a special token is missing or has
    /// another id).
    #[error("not the Inkling 2 Mini tokenizer: {0}")]
    NotInkling(String),
    /// A token id outside the vocabulary.
    #[error("token id {0} is outside the vocabulary")]
    UnknownTokenId(u32),
    /// The chat template does not compile or failed while rendering for a reason other than
    /// its own `raise_exception`.
    #[error("chat template: {0}")]
    Template(#[from] minijinja::Error),
    /// The chat template refused the request with `raise_exception(message)` (for example an
    /// unknown role or an image in an assistant message). A client error: answer 400 with the
    /// message.
    #[error("{0}")]
    TemplateRejected(String),
    /// A `reasoning_effort` the front does not understand. A client error.
    #[error(
        "unknown reasoning effort {0}: use none, minimal, low, medium, high or max (or a number from 0 to 0.99)"
    )]
    InvalidEffort(String),
    /// A value could not be serialised to JSON in the template's `tojson` filter.
    #[error("tojson: {0}")]
    Json(String),
}

/// Result alias of this crate.
pub type Result<T, E = FrontError> = std::result::Result<T, E>;
