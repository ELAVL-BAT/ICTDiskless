//! MS-VHDX v1 reader, chain resolver, firmware detector, and offline writer (§9.6.2–§9.6.3).

pub mod bat;
pub mod bitmap;
pub mod chain;
pub mod guid;
pub mod header;
pub mod log;
pub mod metadata;
pub mod parent;
pub mod region;
pub mod writer;

pub use chain::{detect_firmware, VhdxChain, VhdxDevice};
pub use writer::{create_differencing, create_dynamic};
