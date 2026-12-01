//! Virtual disk storage engine (`BlockDevice`, VHDX reader/writer, `.wb` overlay) — Phase 3 & Phase 7.

#![forbid(unsafe_code)]

pub mod device;
pub mod overlay;
pub mod rawfile;
pub mod vhdx;
pub mod zero;

pub use device::{sha256_device, BlockDevice, StorageError};
pub use overlay::{OverlayDevice, OverlayMode};
pub use rawfile::RawFileDevice;
pub use vhdx::{create_differencing, create_dynamic, detect_firmware, VhdxChain, VhdxDevice};
pub use zero::ZeroDevice;
