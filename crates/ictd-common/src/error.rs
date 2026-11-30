//! Error types for `ictd-common`.

use std::path::PathBuf;
use thiserror::Error;

/// Errors produced by shared configuration, validation, and filesystem helpers.
#[derive(Debug, Error)]
pub enum CommonError {
    #[error("IO error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse config TOML at {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },

    #[error("failed to serialize config TOML: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("failed to initialize logging: {0}")]
    LoggingInit(String),

    #[error("invalid admin token in {0}")]
    InvalidToken(PathBuf),
}
