//! Unified error types and HTTP status code mapping for Ultimate Router.

use thiserror::Error;

/// Canonical result alias for Ultimate Router operations.
pub type UrResult<T> = Result<T, UrError>;

/// Core error type shared across all Ultimate Router crates.
#[derive(Debug, Error)]
pub enum UrError {
    /// Configuration loading, parsing, or schema error.
    #[error("configuration error: {0}")]
    Config(String),

    /// Requested provider or account was not found in the registry or config.
    #[error("provider not found: {0}")]
    ProviderNotFound(String),

    /// Upstream or OAuth/cookie authentication error.
    #[error("authentication error: {0}")]
    Auth(String),

    /// Request was rate-limited locally or by an upstream provider.
    #[error("rate limited: {message}")]
    RateLimited {
        message: String,
        retry_after_secs: Option<u64>,
    },

    /// Circuit breaker is open for the selected provider/account.
    #[error("circuit open for '{provider}'")]
    CircuitOpen {
        provider: String,
        retry_after_secs: Option<u64>,
    },

    /// Protocol/wire-format translation failure.
    #[error("protocol translation error: {0}")]
    Translation(String),

    /// Upstream HTTP error response.
    #[error("upstream error (HTTP {status}): {body}")]
    Upstream { status: u16, body: String },

    /// Routing decision or fallback resolution error.
    #[error("routing error: {0}")]
    Routing(String),

    /// Persistence/SQLite/encryption storage error.
    #[error("storage error: {0}")]
    Storage(String),

    /// Client input or request payload validation error.
    #[error("validation error: {0}")]
    Validation(String),

    /// Client is unauthorized to call the gateway (bad/missing API key or policy denied).
    #[error("unauthorized: {0}")]
    Unauthorized(String),

    /// Budget, RPM/TPM, or provider quota has been exceeded.
    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),

    /// Unexpected internal error.
    #[error("internal error: {0}")]
    Internal(String),
}

impl UrError {
    /// Create a `Config` error.
    pub fn config(msg: impl Into<String>) -> Self {
        Self::Config(msg.into())
    }

    /// Create a `ProviderNotFound` error.
    pub fn provider_not_found(provider: impl Into<String>) -> Self {
        Self::ProviderNotFound(provider.into())
    }

    /// Create an `Auth` error.
    pub fn auth(msg: impl Into<String>) -> Self {
        Self::Auth(msg.into())
    }

    /// Create a `RateLimited` error.
    pub fn rate_limited(message: impl Into<String>, retry_after_secs: Option<u64>) -> Self {
        Self::RateLimited {
            message: message.into(),
            retry_after_secs,
        }
    }

    /// Create a `CircuitOpen` error.
    pub fn circuit_open(provider: impl Into<String>, retry_after_secs: Option<u64>) -> Self {
        Self::CircuitOpen {
            provider: provider.into(),
            retry_after_secs,
        }
    }

    /// Create a `Translation` error.
    pub fn translation(msg: impl Into<String>) -> Self {
        Self::Translation(msg.into())
    }

    /// Create an `Upstream` error.
    pub fn upstream(status: u16, body: impl Into<String>) -> Self {
        Self::Upstream {
            status,
            body: body.into(),
        }
    }

    /// Create a `Routing` error.
    pub fn routing(msg: impl Into<String>) -> Self {
        Self::Routing(msg.into())
    }

    /// Create a `Storage` error.
    pub fn storage(msg: impl Into<String>) -> Self {
        Self::Storage(msg.into())
    }

    /// Create a `Validation` error.
    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }

    /// Create an `Unauthorized` error.
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::Unauthorized(msg.into())
    }

    /// Create a `QuotaExceeded` error.
    pub fn quota_exceeded(msg: impl Into<String>) -> Self {
        Self::QuotaExceeded(msg.into())
    }

    /// Create an `Internal` error.
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    /// Map this error to an appropriate HTTP status code.
    pub fn status_code(&self) -> u16 {
        match self {
            Self::Config(_) => 500,
            Self::ProviderNotFound(_) => 404,
            Self::Auth(_) => 401,
            Self::RateLimited { .. } => 429,
            Self::CircuitOpen { .. } => 503,
            Self::Translation(_) => 502,
            Self::Upstream { status, .. } => {
                if (400..600).contains(status) {
                    *status
                } else {
                    502
                }
            }
            Self::Routing(_) => 503,
            Self::Storage(_) => 500,
            Self::Validation(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::QuotaExceeded(_) => 429,
            Self::Internal(_) => 500,
        }
    }

    /// Machine-readable error code string suitable for OpenAI/Anthropic error envelopes.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Config(_) => "configuration_error",
            Self::ProviderNotFound(_) => "provider_not_found",
            Self::Auth(_) => "authentication_error",
            Self::RateLimited { .. } => "rate_limit_error",
            Self::CircuitOpen { .. } => "circuit_open",
            Self::Translation(_) => "translation_error",
            Self::Upstream { .. } => "upstream_error",
            Self::Routing(_) => "routing_error",
            Self::Storage(_) => "storage_error",
            Self::Validation(_) => "invalid_request_error",
            Self::Unauthorized(_) => "unauthorized",
            Self::QuotaExceeded(_) => "quota_exceeded",
            Self::Internal(_) => "internal_error",
        }
    }

    /// Returns `retry_after_secs` if this error suggests a backoff duration.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Self::RateLimited {
                retry_after_secs, ..
            }
            | Self::CircuitOpen {
                retry_after_secs, ..
            } => *retry_after_secs,
            _ => None,
        }
    }

    /// Whether this error is generally safe to retry against a fallback target.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::RateLimited { .. } | Self::CircuitOpen { .. } => true,
            Self::Upstream { status, .. } => {
                matches!(*status, 408 | 429 | 500 | 502 | 503 | 504 | 529)
            }
            _ => false,
        }
    }

    /// Format as an OpenAI-compatible JSON error payload.
    pub fn to_openai_error_json(&self) -> serde_json::Value {
        serde_json::json!({
            "error": {
                "message": self.to_string(),
                "type": self.error_code(),
                "code": self.error_code(),
                "status": self.status_code(),
            }
        })
    }

    /// Format as an Anthropic-compatible JSON error payload.
    pub fn to_anthropic_error_json(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "error",
            "error": {
                "type": self.error_code(),
                "message": self.to_string(),
            }
        })
    }
}

impl From<serde_json::Error> for UrError {
    fn from(err: serde_json::Error) -> Self {
        Self::Translation(format!("JSON error: {err}"))
    }
}

impl From<std::io::Error> for UrError {
    fn from(err: std::io::Error) -> Self {
        Self::Storage(format!("I/O error: {err}"))
    }
}

impl From<url::ParseError> for UrError {
    fn from(err: url::ParseError) -> Self {
        Self::Validation(format!("invalid URL: {err}"))
    }
}

impl From<regex::Error> for UrError {
    fn from(err: regex::Error) -> Self {
        Self::Validation(format!("invalid regex: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_map_correctly() {
        assert_eq!(UrError::config("bad").status_code(), 500);
        assert_eq!(UrError::provider_not_found("x").status_code(), 404);
        assert_eq!(UrError::auth("expired").status_code(), 401);
        assert_eq!(UrError::rate_limited("429", Some(30)).status_code(), 429);
        assert_eq!(UrError::circuit_open("openai", Some(60)).status_code(), 503);
        assert_eq!(UrError::translation("bad sse").status_code(), 502);
        assert_eq!(UrError::upstream(503, "down").status_code(), 503);
        assert_eq!(UrError::upstream(418, "teapot").status_code(), 418);
        assert_eq!(UrError::upstream(200, "weird").status_code(), 502);
        assert_eq!(UrError::routing("no target").status_code(), 503);
        assert_eq!(UrError::storage("disk").status_code(), 500);
        assert_eq!(UrError::validation("empty model").status_code(), 400);
        assert_eq!(UrError::unauthorized("missing key").status_code(), 401);
        assert_eq!(UrError::quota_exceeded("daily cap").status_code(), 429);
        assert_eq!(UrError::internal("panic").status_code(), 500);
    }

    #[test]
    fn retryable_and_envelopes() {
        let rl = UrError::rate_limited("slow down", Some(15));
        assert!(rl.is_retryable());
        assert_eq!(rl.retry_after_secs(), Some(15));
        assert_eq!(rl.to_openai_error_json()["error"]["status"], 429);
        assert_eq!(
            rl.to_anthropic_error_json()["error"]["type"],
            "rate_limit_error"
        );

        assert!(UrError::upstream(529, "overloaded").is_retryable());
        assert!(!UrError::upstream(400, "bad request").is_retryable());
        assert!(!UrError::validation("invalid").is_retryable());
    }
}
