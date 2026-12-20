use std::collections::BTreeMap;

use thiserror::Error;

/// Errors the store reports. Each maps to one HTTP status in the hub.
#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    InvalidArgument(String),
    /// No valid credentials were given.
    #[error("{0}")]
    Unauthenticated(String),
    /// The caller is signed in but not allowed to do this.
    #[error("{0}")]
    PermissionDenied(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    AlreadyExists(String),
    /// The caller's ETag no longer matches: someone changed the record first.
    #[error("{0}")]
    FailedPrecondition(String),
    /// Too many attempts; try again later.
    #[error("{0}")]
    ResourceExhausted(String),
    /// Structured RFC 9457 Problem Details error (e.g., returned by a `before_*` hook or runtime timeout).
    #[error("{detail}")]
    Problem {
        status: u16,
        title: String,
        detail: String,
        field_errors: Option<BTreeMap<String, String>>,
    },
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::InvalidArgument(msg.into())
    }

    pub fn is_unauthenticated(&self) -> bool {
        matches!(self, Error::Unauthenticated(_))
    }
}
