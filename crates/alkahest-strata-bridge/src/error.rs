//! Errors: start-up failures of the bridge and HTTP errors in llama-server's shape.

use std::path::PathBuf;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// Failures that stop the bridge from starting or serving.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// The tokenizer or chat template could not be loaded.
    #[error("{what} {path}: {source}")]
    Front {
        /// `tokenizer` or `chat template`.
        what: &'static str,
        /// The file.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: alkahest_strata_front::FrontError,
    },
    /// The HTTP listener failed.
    #[error("HTTP server: {0}")]
    Io(#[from] std::io::Error),
    /// `strata-inkling --export-tokenizer` failed or wrote no tokenizer.
    #[error("exporting the tokenizer of {model} into {dir}: {reason}")]
    TokenizerExport {
        /// The model file.
        model: PathBuf,
        /// The target directory.
        dir: PathBuf,
        /// What went wrong.
        reason: String,
    },
}

/// An HTTP error answered as `{"error": {"code", "message", "type"}}`, the shape llama-server
/// uses and Alkahest's proxy reads (`error.message`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status.
    pub status: StatusCode,
    /// Human-readable message.
    pub message: String,
}

impl ApiError {
    /// A 400: the request is invalid or asks for something this engine cannot do.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    /// A 503: the engine is still loading, or the bridge is shutting down.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: message.into(),
        }
    }

    /// A 502: the engine process is gone or broke the protocol.
    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            message: message.into(),
        }
    }

    /// A 500: the engine refused the request for a reason that is not the client's.
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }

    /// llama-server's `error.type` for the status.
    pub fn kind(&self) -> &'static str {
        match self.status {
            StatusCode::BAD_REQUEST => "invalid_request_error",
            StatusCode::NOT_FOUND => "not_found_error",
            StatusCode::SERVICE_UNAVAILABLE => "unavailable_error",
            _ => "server_error",
        }
    }

    /// The JSON error body.
    pub fn body(&self) -> serde_json::Value {
        json!({"error": {"code": self.status.as_u16(), "message": self.message, "type": self.kind()}})
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body())).into_response()
    }
}
