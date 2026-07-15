//! Typed error system for mana-brain-core.
//!
//! `BrainError` replaces `anyhow::Error` in the public API surface.
//! Internal code may still use `anyhow` for quick prototyping and
//! [`anyhow::Context`] for attaching context.
//!
//! External consumers get typed, matchable errors.
//! Foundation-grade libraries must not leak `anyhow`.

use thiserror::Error;

/// All errors that the brain core library can produce.
///
/// All variants are `#[non_exhaustive]` so adding new error kinds is
/// never a breaking change.
#[derive(Debug, Error)]
#[non_exhaustive]
#[must_use = "errors must be handled — use ? or match"]
pub enum BrainError {
    /// Failed to load or parse configuration.
    #[error("config: {0}")]
    Config(String),

    /// Zenoh session or transport layer error.
    #[error("zenoh: {0}")]
    Zenoh(String),

    /// Data plane (mana-bus) error — transport or slot-lookup failure.
    #[error("bus: {0}")]
    Bus(String),

    /// Invalid system mode transition.
    #[error("invalid mode transition: {0} → {1}")]
    InvalidModeTransition(String, String),

    /// Serialization or deserialization failure.
    #[error("serialization: {0}")]
    Serialization(String),

    /// An invariant was violated — always a bug.
    #[error("internal invariant: {0}")]
    Internal(String),

    /// Catch-all for external errors that don't fit the above categories.
    /// Prefer specific variants when possible.
    #[error("{0}")]
    Other(String),
}

/// Convenience conversion from `anyhow::Error`. Keeps the
/// human-readable message and discards the backtrace chain.
impl From<anyhow::Error> for BrainError {
    fn from(e: anyhow::Error) -> Self {
        BrainError::Other(format!("{e:#}"))
    }
}

/// Convenience conversion from `serde_json::Error`.
impl From<serde_json::Error> for BrainError {
    fn from(e: serde_json::Error) -> Self {
        BrainError::Serialization(e.to_string())
    }
}

/// Convenience conversion from `std::io::Error`.
impl From<std::io::Error> for BrainError {
    fn from(e: std::io::Error) -> Self {
        BrainError::Config(e.to_string())
    }
}

/// Convenience conversion from `toml::de::Error`.
impl From<toml::de::Error> for BrainError {
    fn from(e: toml::de::Error) -> Self {
        BrainError::Config(e.to_string())
    }
}

/// Result alias used throughout the public API of `mana-brain-core`.
pub type Result<T> = std::result::Result<T, BrainError>;
