//! Read-only TFTP server with blksize, tsize, timeout, and windowsize options (§9.3).

#![forbid(unsafe_code)]

pub mod packet;
pub mod server;
pub mod transfer;

pub use server::{sanitize_tftp_path, start_tftp_service, sync_tftp_assets, TftpServiceHandle};
