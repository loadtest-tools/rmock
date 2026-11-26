// SPDX-License-Identifier: Apache-2.0

use std::path::PathBuf;

use thiserror::Error;
use uuid::Uuid;

/// Errors produced by stub mapping stores and file mappings.
#[derive(Debug, Error)]
pub enum StoreError {
    /// A mapping with the same ID already exists.
    #[error("stub mapping already exists: {0}")]
    DuplicateId(Uuid),

    /// A mapping was not found.
    #[error("stub mapping not found: {0}")]
    NotFound(Uuid),

    /// A file operation failed.
    #[error("mapping file operation failed for {path}: {source}")]
    Io {
        /// Path being accessed.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },

    /// A mapping file was not valid JSON.
    #[error("invalid mapping JSON in {path}: {source}")]
    Json {
        /// File path.
        path: PathBuf,
        /// Parser error.
        #[source]
        source: serde_json::Error,
    },

    /// A parsed mapping was structurally invalid.
    #[error("invalid stub mapping in {path}: {message}")]
    Mapping {
        /// File path or logical source.
        path: PathBuf,
        /// Validation message.
        message: String,
    },

    /// A service-level validation failed.
    #[error("{0}")]
    Invalid(String),
}

/// Result type for store operations.
pub type StoreResult<T> = Result<T, StoreError>;
