//! Error types for `ictd-net`.

use std::net::SocketAddr;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("failed to enumerate network adapters: {0}")]
    AdapterEnum(#[from] ictd_winapi::WinApiError),

    #[error("failed to bind socket at {addr}: {source}{hint}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
        hint: String,
    },

    #[error("socket configuration error at {addr}: {source}")]
    SocketConfig {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
}
