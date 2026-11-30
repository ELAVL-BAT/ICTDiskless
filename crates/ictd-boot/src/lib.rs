//! HTTP Boot API (`axum` router) and iPXE script renderer (§9.4, §9.5).

#![forbid(unsafe_code)]

pub mod routes;
pub mod scripts;

pub use routes::{build_boot_router, BootAppState};
pub use scripts::sanitize_ipxe_text;
