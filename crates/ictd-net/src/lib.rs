//! Network interface enumeration and UDP/TCP socket binding helpers (§9.1).

#![forbid(unsafe_code)]

pub mod error;
pub mod interfaces;
pub mod udp;

pub use error::NetError;
pub use interfaces::{find_by_ip, list_interfaces, pick_default_lab_adapter, NetworkInterface};
pub use udp::{bind_dhcp_socket, bind_udp_unicast, port_conflict_hint};
