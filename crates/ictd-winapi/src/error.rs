//! Error types for `ictd-winapi`.

use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WinApiError {
    #[error("Win32 call {call} failed with code {code}: {message}")]
    Win32 {
        call: &'static str,
        code: u32,
        message: String,
    },

    #[error("failed to apply ACL on {path}: {message}")]
    Acl { path: PathBuf, message: String },

    #[error("invalid input for {call}: {message}")]
    InvalidInput { call: &'static str, message: String },

    #[error("timed out waiting for {what}")]
    Timeout { what: String },

    #[error("unexpected registry value type for '{name}': expected {expected}, got {actual}")]
    RegistryType {
        name: String,
        expected: u32,
        actual: u32,
    },

    #[error("command '{cmd}' failed: {message}")]
    Command { cmd: String, message: String },
}

impl WinApiError {
    /// Constructs a [`WinApiError::Win32`] from a Win32 error code and call name.
    #[must_use]
    pub fn from_code(call: &'static str, code: u32) -> Self {
        Self::Win32 {
            call,
            code,
            message: std::io::Error::from_raw_os_error(code as i32).to_string(),
        }
    }

    /// Constructs a [`WinApiError::Win32`] from a `windows_core::Error`.
    #[must_use]
    pub fn from_windows_err(call: &'static str, err: windows::core::Error) -> Self {
        Self::Win32 {
            call,
            code: err.code().0 as u32,
            message: err.to_string(),
        }
    }
}
