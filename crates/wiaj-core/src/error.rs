//! Error types for `wiaj-core`.

use std::fmt;

/// Unified error type for all fallible operations in `wiaj-core`.
///
/// Maps Java exceptions from the original plugin:
/// - `IllegalArgumentException` -> [`CoreError::InvalidArgument`]
/// - `ArithmeticException` (overflow) -> [`CoreError::Overflow`]
/// - `IllegalStateException` -> [`CoreError::InvalidState`]
/// - Serialization / schema failures -> [`CoreError::Parse`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    /// Java: `IllegalArgumentException`.
    InvalidArgument(String),
    /// Java: `ArithmeticException` (integer overflow).
    Overflow(String),
    /// Java: `IllegalStateException`.
    InvalidState(String),
    /// JSON or TOML syntax / schema error.
    Parse(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(msg)
            | Self::Overflow(msg)
            | Self::InvalidState(msg)
            | Self::Parse(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CoreError {}
