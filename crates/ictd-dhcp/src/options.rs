//! RFC 2132 DHCP options codec and typed helpers.

use std::net::Ipv4Addr;

pub const OPT_PAD: u8 = 0;
pub const OPT_SUBNET_MASK: u8 = 1;
pub const OPT_ROUTER: u8 = 3;
pub const OPT_DNS: u8 = 6;
pub const OPT_HOSTNAME: u8 = 12;
pub const OPT_DOMAIN_NAME: u8 = 15;
pub const OPT_VENDOR_SPECIFIC: u8 = 43;
pub const OPT_REQUESTED_IP: u8 = 50;
pub const OPT_LEASE_TIME: u8 = 51;
pub const OPT_OVERLOAD: u8 = 52;
pub const OPT_MESSAGE_TYPE: u8 = 53;
pub const OPT_SERVER_ID: u8 = 54;
pub const OPT_PARAM_REQUEST_LIST: u8 = 55;
pub const OPT_MAX_MESSAGE_SIZE: u8 = 57;
pub const OPT_RENEWAL_TIME: u8 = 58;
pub const OPT_REBINDING_TIME: u8 = 59;
pub const OPT_VENDOR_CLASS_ID: u8 = 60;
pub const OPT_CLIENT_ID: u8 = 61;
pub const OPT_TFTP_SERVER_NAME: u8 = 66;
pub const OPT_BOOTFILE_NAME: u8 = 67;
pub const OPT_USER_CLASS: u8 = 77;
pub const OPT_CLIENT_ARCH: u8 = 93;
pub const OPT_CLIENT_NDI: u8 = 94;
pub const OPT_CLIENT_UUID: u8 = 97;
pub const OPT_IPXE_ENCAP: u8 = 175;
pub const OPT_END: u8 = 255;

/// DHCP Message Type (option 53).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DhcpMessageType {
    Discover = 1,
    Offer = 2,
    Request = 3,
    Decline = 4,
    Ack = 5,
    Nak = 6,
    Release = 7,
    Inform = 8,
}

impl DhcpMessageType {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Discover),
            2 => Some(Self::Offer),
            3 => Some(Self::Request),
            4 => Some(Self::Decline),
            5 => Some(Self::Ack),
            6 => Some(Self::Nak),
            7 => Some(Self::Release),
            8 => Some(Self::Inform),
            _ => None,
        }
    }
}

/// A single raw DHCP TLV option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDhcpOption {
    pub code: u8,
    pub data: Vec<u8>,
}

/// Ordered collection of DHCP options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DhcpOptions {
    items: Vec<RawDhcpOption>,
}

impl DhcpOptions {
    #[must_use]
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    #[must_use]
    pub fn items(&self) -> &[RawDhcpOption] {
        &self.items
    }

    #[must_use]
    pub fn get(&self, code: u8) -> Option<&[u8]> {
        self.items
            .iter()
            .find(|o| o.code == code)
            .map(|o| o.data.as_slice())
    }

    #[must_use]
    pub fn contains(&self, code: u8) -> bool {
        self.items.iter().any(|o| o.code == code)
    }

    pub fn push(&mut self, code: u8, data: Vec<u8>) {
        if code == OPT_PAD || code == OPT_END {
            return;
        }
        self.items.push(RawDhcpOption { code, data });
    }

    pub fn set(&mut self, code: u8, data: Vec<u8>) {
        if code == OPT_PAD || code == OPT_END {
            return;
        }
        if let Some(existing) = self.items.iter_mut().find(|o| o.code == code) {
            existing.data = data;
        } else {
            self.items.push(RawDhcpOption { code, data });
        }
    }

    #[must_use]
    pub fn message_type(&self) -> Option<DhcpMessageType> {
        self.get(OPT_MESSAGE_TYPE)
            .and_then(|d| d.first().copied())
            .and_then(DhcpMessageType::from_u8)
    }

    pub fn set_message_type(&mut self, msg_type: DhcpMessageType) {
        self.set(OPT_MESSAGE_TYPE, vec![msg_type as u8]);
    }

    #[must_use]
    pub fn requested_ip(&self) -> Option<Ipv4Addr> {
        parse_ipv4(self.get(OPT_REQUESTED_IP)?)
    }

    #[must_use]
    pub fn server_id(&self) -> Option<Ipv4Addr> {
        parse_ipv4(self.get(OPT_SERVER_ID)?)
    }

    pub fn set_ipv4(&mut self, code: u8, ip: Ipv4Addr) {
        self.set(code, ip.octets().to_vec());
    }

    pub fn set_ipv4_list(&mut self, code: u8, ips: &[Ipv4Addr]) {
        let mut buf = Vec::with_capacity(ips.len() * 4);
        for ip in ips {
            buf.extend_from_slice(&ip.octets());
        }
        self.set(code, buf);
    }

    pub fn set_u32(&mut self, code: u8, val: u32) {
        self.set(code, val.to_be_bytes().to_vec());
    }

    pub fn set_str(&mut self, code: u8, s: &str) {
        self.set(code, s.as_bytes().to_vec());
    }

    #[must_use]
    pub fn vendor_class_str(&self) -> Option<&str> {
        std::str::from_utf8(self.get(OPT_VENDOR_CLASS_ID)?).ok()
    }

    /// Parses DHCP option 77 (User Class). Supports both RFC 3004 length-prefixed format
    /// and plain ASCII string (used by iPXE).
    #[must_use]
    pub fn contains_user_class(&self, needle: &str) -> bool {
        let Some(raw) = self.get(OPT_USER_CLASS) else {
            return false;
        };
        if raw == needle.as_bytes() {
            return true;
        }
        // RFC 3004 length-prefixed instances
        let mut idx = 0usize;
        while idx < raw.len() {
            let len = raw[idx] as usize;
            idx += 1;
            if len == 0 || idx + len > raw.len() {
                return false;
            }
            if &raw[idx..idx + len] == needle.as_bytes() {
                return true;
            }
            idx += len;
        }
        false
    }

    #[must_use]
    pub fn client_arch(&self) -> Option<u16> {
        let data = self.get(OPT_CLIENT_ARCH)?;
        if data.len() >= 2 {
            Some(u16::from_be_bytes([data[0], data[1]]))
        } else {
            None
        }
    }

    #[must_use]
    pub fn client_uuid(&self) -> Option<&[u8]> {
        self.get(OPT_CLIENT_UUID)
    }

    /// Parses option bytes starting immediately after the 4-byte DHCP magic cookie.
    pub fn decode_slice(mut input: &[u8]) -> Self {
        let mut out = Self::new();
        while !input.is_empty() {
            let code = input[0];
            input = &input[1..];
            if code == OPT_PAD {
                continue;
            }
            if code == OPT_END {
                break;
            }
            if input.is_empty() {
                break;
            }
            let len = input[0] as usize;
            input = &input[1..];
            if input.len() < len {
                break;
            }
            let data = &input[..len];
            input = &input[len..];
            // Per §9.2.2: ignore option overload (52) on input.
            if code != OPT_OVERLOAD {
                out.push(code, data.to_vec());
            }
        }
        out
    }

    pub fn encode_into(&self, dst: &mut Vec<u8>) {
        for opt in &self.items {
            if opt.code == OPT_PAD || opt.code == OPT_END || opt.code == OPT_OVERLOAD {
                continue;
            }
            for chunk in opt.data.chunks(255) {
                dst.push(opt.code);
                dst.push(chunk.len() as u8);
                dst.extend_from_slice(chunk);
            }
            if opt.data.is_empty() {
                dst.push(opt.code);
                dst.push(0);
            }
        }
        dst.push(OPT_END);
    }
}

/// PXE option 43 sub-option 6 (`PXE_DISCOVERY_CONTROL = 0x08`) + `0xFF` end (§9.2.5).
#[must_use]
pub fn build_pxe_vendor_option43() -> Vec<u8> {
    vec![6, 1, 0x08, 0xFF]
}

fn parse_ipv4(data: &[u8]) -> Option<Ipv4Addr> {
    if data.len() == 4 {
        Some(Ipv4Addr::new(data[0], data[1], data[2], data[3]))
    } else {
        None
    }
}
