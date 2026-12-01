//! RFC 7143 §10 & §11 iSCSI opcodes, flags, and status codes.

/// Immediate delivery bit (`I`) in BHS byte 0.
pub const IMMEDIATE_BIT: u8 = 0x40;

/// Opcode mask in BHS byte 0 (`bhs[0] & OPCODE_MASK`).
pub const OPCODE_MASK: u8 = 0x3F;

/// Final bit (`F`) / Transit bit (`T`) in BHS byte 1.
pub const FINAL_BIT: u8 = 0x80;

/// Continue bit (`C`) in BHS byte 1 (Login/Text).
pub const CONTINUE_BIT: u8 = 0x40;

/// Reserved / invalid Initiator or Target Transfer Tag sentinel.
pub const TAG_RESERVED: u32 = 0xFFFF_FFFF;

/// Initiator-to-target opcodes (RFC 7143 §11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InitiatorOpcode {
    NopOut = 0x00,
    ScsiCommand = 0x01,
    ScsiTaskMgmt = 0x02,
    LoginRequest = 0x03,
    TextRequest = 0x04,
    ScsiDataOut = 0x05,
    LogoutRequest = 0x06,
    SnackRequest = 0x10,
}

impl InitiatorOpcode {
    /// Parses a masked 6-bit opcode byte (`raw & OPCODE_MASK`).
    #[must_use]
    pub const fn from_byte(raw: u8) -> Option<Self> {
        match raw & OPCODE_MASK {
            0x00 => Some(Self::NopOut),
            0x01 => Some(Self::ScsiCommand),
            0x02 => Some(Self::ScsiTaskMgmt),
            0x03 => Some(Self::LoginRequest),
            0x04 => Some(Self::TextRequest),
            0x05 => Some(Self::ScsiDataOut),
            0x06 => Some(Self::LogoutRequest),
            0x10 => Some(Self::SnackRequest),
            _ => None,
        }
    }
}

/// Target-to-initiator opcodes (RFC 7143 §11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TargetOpcode {
    NopIn = 0x20,
    ScsiResponse = 0x21,
    ScsiTaskMgmtResponse = 0x22,
    LoginResponse = 0x23,
    TextResponse = 0x24,
    ScsiDataIn = 0x25,
    LogoutResponse = 0x26,
    ReadyToTransfer = 0x31,
    AsyncMessage = 0x32,
    Reject = 0x3F,
}

impl TargetOpcode {
    /// Parses a masked 6-bit opcode byte (`raw & OPCODE_MASK`).
    #[must_use]
    pub const fn from_byte(raw: u8) -> Option<Self> {
        match raw & OPCODE_MASK {
            0x20 => Some(Self::NopIn),
            0x21 => Some(Self::ScsiResponse),
            0x22 => Some(Self::ScsiTaskMgmtResponse),
            0x23 => Some(Self::LoginResponse),
            0x24 => Some(Self::TextResponse),
            0x25 => Some(Self::ScsiDataIn),
            0x26 => Some(Self::LogoutResponse),
            0x31 => Some(Self::ReadyToTransfer),
            0x32 => Some(Self::AsyncMessage),
            0x3F => Some(Self::Reject),
            _ => None,
        }
    }
}

/// Login Response status class + detail (RFC 7143 §11.11.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginStatus {
    pub class: u8,
    pub detail: u8,
}

impl LoginStatus {
    pub const SUCCESS: Self = Self {
        class: 0x00,
        detail: 0x00,
    };
    pub const TARGET_MOVED_TEMPORARILY: Self = Self {
        class: 0x01,
        detail: 0x00,
    };
    pub const TARGET_MOVED_PERMANENTLY: Self = Self {
        class: 0x01,
        detail: 0x01,
    };
    pub const INITIATOR_ERROR: Self = Self {
        class: 0x02,
        detail: 0x00,
    };
    pub const AUTHENTICATION_FAILURE: Self = Self {
        class: 0x02,
        detail: 0x01,
    };
    pub const AUTHORIZATION_FAILURE: Self = Self {
        class: 0x02,
        detail: 0x02,
    };
    pub const TARGET_NOT_FOUND: Self = Self {
        class: 0x02,
        detail: 0x03,
    };
    pub const TARGET_REMOVED: Self = Self {
        class: 0x02,
        detail: 0x04,
    };
    pub const UNSUPPORTED_VERSION: Self = Self {
        class: 0x02,
        detail: 0x05,
    };
    pub const TOO_MANY_CONNECTIONS: Self = Self {
        class: 0x02,
        detail: 0x06,
    };
    pub const MISSING_PARAMETER: Self = Self {
        class: 0x02,
        detail: 0x07,
    };
    pub const CANT_INCLUDE_IN_SESSION: Self = Self {
        class: 0x02,
        detail: 0x08,
    };
    pub const SESSION_TYPE_NOT_SUPPORTED: Self = Self {
        class: 0x02,
        detail: 0x09,
    };
    pub const SESSION_DOES_NOT_EXIST: Self = Self {
        class: 0x02,
        detail: 0x0A,
    };
    pub const INVALID_DURING_LOGIN: Self = Self {
        class: 0x02,
        detail: 0x0B,
    };
    pub const TARGET_ERROR: Self = Self {
        class: 0x03,
        detail: 0x00,
    };
    pub const SERVICE_UNAVAILABLE: Self = Self {
        class: 0x03,
        detail: 0x01,
    };
    pub const OUT_OF_RESOURCES: Self = Self {
        class: 0x03,
        detail: 0x02,
    };

    #[must_use]
    pub const fn is_success(self) -> bool {
        self.class == 0x00 && self.detail == 0x00
    }
}

/// Login phase stages (`CSG` / `NSG`, RFC 7143 §11.10.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LoginStage {
    SecurityNegotiation = 0,
    LoginOperationalNegotiation = 1,
    FullFeaturePhase = 3,
}

impl LoginStage {
    #[must_use]
    pub const fn from_bits(val: u8) -> Option<Self> {
        match val & 0x03 {
            0 => Some(Self::SecurityNegotiation),
            1 => Some(Self::LoginOperationalNegotiation),
            3 => Some(Self::FullFeaturePhase),
            _ => None,
        }
    }
}

/// Reject PDU reason codes (RFC 7143 §11.17.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RejectReason {
    DataDigestError = 0x02,
    SnackReject = 0x03,
    ProtocolError = 0x04,
    CommandNotSupported = 0x05,
    ImmediateCommandReject = 0x06,
    TaskInProgress = 0x07,
    InvalidDataAck = 0x08,
    InvalidPduField = 0x09,
    LongOperationReject = 0x0A,
    NegotiationReset = 0x0B,
    WaitingForLogout = 0x0C,
}

/// Task management function codes (RFC 7143 §11.5.1).
pub mod task_mgmt_fn {
    pub const ABORT_TASK: u8 = 1;
    pub const ABORT_TASK_SET: u8 = 2;
    pub const CLEAR_ACA: u8 = 3;
    pub const CLEAR_TASK_SET: u8 = 4;
    pub const LOGICAL_UNIT_RESET: u8 = 5;
    pub const TARGET_WARM_RESET: u8 = 6;
    pub const TARGET_COLD_RESET: u8 = 7;
    pub const TASK_REASSIGN: u8 = 8;
}

/// Task management response codes (RFC 7143 §11.6.1).
pub mod task_mgmt_resp {
    pub const FUNCTION_COMPLETE: u8 = 0;
    pub const TASK_DOES_NOT_EXIST: u8 = 1;
    pub const LUN_DOES_NOT_EXIST: u8 = 2;
    pub const FUNCTION_NOT_SUPPORTED: u8 = 5;
    pub const FUNCTION_REJECTED: u8 = 255;
}

/// Logout request reason codes (RFC 7143 §11.14.1).
pub mod logout_reason {
    pub const CLOSE_SESSION: u8 = 0;
    pub const CLOSE_CONNECTION: u8 = 1;
    pub const REMOVE_CONNECTION_FOR_RECOVERY: u8 = 2;
}

/// Logout response codes (RFC 7143 §11.15.1).
pub mod logout_resp {
    pub const SUCCESS: u8 = 0;
    pub const CID_NOT_FOUND: u8 = 1;
    pub const RECOVERY_NOT_SUPPORTED: u8 = 2;
    pub const CLEANUP_FAILED: u8 = 3;
}
