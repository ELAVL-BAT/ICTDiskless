//! Localhost Admin REST API and shared DTOs (§9.11).

#![forbid(unsafe_code)]

pub mod auth;
pub mod dto;
pub mod routes;

pub use routes::{build_admin_router, AdminAppState};
