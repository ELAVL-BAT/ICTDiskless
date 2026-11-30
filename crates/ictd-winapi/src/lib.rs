//! Safe RAII wrappers over Windows Win32 APIs.
//! All `unsafe` Win32 FFI in the workspace is confined to this crate.

pub mod adapters;
pub mod disk_ioctl;
pub mod elevate;
pub mod error;
pub mod firewall;
pub mod hive;
pub mod security;
pub mod sparse;
pub mod virtdisk;
pub mod volume;

pub use adapters::{list_ipv4_adapters, AdapterInfo};
pub use disk_ioctl::{bring_disk_online, get_disk_number, RawDiskReader};
pub use elevate::{is_elevated, relaunch_elevated};
pub use error::WinApiError;
pub use firewall::{add_firewall_rules, firewall_rules_present, remove_firewall_rules};
pub use hive::{inject_hostname, inspect_system_hive, AppHive, SystemHiveInfo};
pub use security::restrict_file_to_admins;
pub use sparse::set_sparse_file;
pub use virtdisk::{
    create_differencing_vhdx, create_dynamic_vhdx, normalize_vhdx_log, open_vhdx, VirtualDiskHandle,
};
pub use volume::{find_volumes_on_disk, find_windows_volume};
