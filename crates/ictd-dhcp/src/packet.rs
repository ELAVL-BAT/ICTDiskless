//! RFC 2131 BOOTP/DHCP packet codec.

use crate::options::DhcpOptions;
use ictd_common::Mac;
use std::net::Ipv4Addr;
use thiserror::Error;

pub const DHCP_MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];
pub const BOOTP_HEADER_LEN: usize = 236;
pub const MIN_DHCP_PACKET_LEN: usize = 300;

pub const OP_BOOTREQUEST: u8 = 1;
pub const OP_BOOTREPLY: u8 = 2;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DhcpCodecError {
    #[error("DHCP packet too short ({0} bytes, minimum 240)")]
    TooShort(usize),
    #[error("invalid DHCP magic cookie")]
    BadMagicCookie,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpPacket {
    pub op: u8,
    pub htype: u8,
    pub hlen: u8,
    pub hops: u8,
    pub xid: u32,
    pub secs: u16,
    pub flags: u16,
    pub ciaddr: Ipv4Addr,
    pub yiaddr: Ipv4Addr,
    pub siaddr: Ipv4Addr,
    pub giaddr: Ipv4Addr,
    pub chaddr: [u8; 16],
    pub sname: [u8; 64],
    pub file: [u8; 128],
    pub options: DhcpOptions,
}

impl DhcpPacket {
    /// Creates a baseline `BOOTREPLY` packet echoing request `xid`, `flags`, `chaddr`, `giaddr`.
    #[must_use]
    pub fn reply_from(req: &Self) -> Self {
        Self {
            op: OP_BOOTREPLY,
            htype: req.htype,
            hlen: req.hlen,
            hops: 0,
            xid: req.xid,
            secs: 0,
            flags: req.flags,
            ciaddr: Ipv4Addr::UNSPECIFIED,
            yiaddr: Ipv4Addr::UNSPECIFIED,
            siaddr: Ipv4Addr::UNSPECIFIED,
            giaddr: req.giaddr,
            chaddr: req.chaddr,
            sname: [0u8; 64],
            file: [0u8; 128],
            options: DhcpOptions::new(),
        }
    }

    /// Extracts the 6-byte Ethernet MAC address when `htype == 1 && hlen == 6`.
    #[must_use]
    pub fn client_mac(&self) -> Option<Mac> {
        if self.htype == 1 && self.hlen == 6 {
            let mut b = [0u8; 6];
            b.copy_from_slice(&self.chaddr[..6]);
            Some(Mac::from_bytes(b))
        } else {
            None
        }
    }

    #[must_use]
    pub fn is_broadcast_reply(&self) -> bool {
        self.ciaddr.is_unspecified() || (self.flags & 0x8000) != 0
    }

    /// Writes a boot filename into the fixed 128-byte BOOTP `file` field.
    pub fn set_file_str(&mut self, name: &str) {
        self.file = [0u8; 128];
        let bytes = name.as_bytes();
        let copy_len = bytes.len().min(127);
        self.file[..copy_len].copy_from_slice(&bytes[..copy_len]);
    }

    pub fn decode(raw: &[u8]) -> Result<Self, DhcpCodecError> {
        if raw.len() < BOOTP_HEADER_LEN + 4 {
            return Err(DhcpCodecError::TooShort(raw.len()));
        }
        if raw[BOOTP_HEADER_LEN..BOOTP_HEADER_LEN + 4] != DHCP_MAGIC_COOKIE {
            return Err(DhcpCodecError::BadMagicCookie);
        }

        let mut chaddr = [0u8; 16];
        chaddr.copy_from_slice(&raw[28..44]);
        let mut sname = [0u8; 64];
        sname.copy_from_slice(&raw[44..108]);
        let mut file = [0u8; 128];
        file.copy_from_slice(&raw[108..236]);

        let options = DhcpOptions::decode_slice(&raw[BOOTP_HEADER_LEN + 4..]);

        Ok(Self {
            op: raw[0],
            htype: raw[1],
            hlen: raw[2],
            hops: raw[3],
            xid: u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]),
            secs: u16::from_be_bytes([raw[8], raw[9]]),
            flags: u16::from_be_bytes([raw[10], raw[11]]),
            ciaddr: Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15]),
            yiaddr: Ipv4Addr::new(raw[16], raw[17], raw[18], raw[19]),
            siaddr: Ipv4Addr::new(raw[20], raw[21], raw[22], raw[23]),
            giaddr: Ipv4Addr::new(raw[24], raw[25], raw[26], raw[27]),
            chaddr,
            sname,
            file,
            options,
        })
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(MIN_DHCP_PACKET_LEN);
        out.push(self.op);
        out.push(self.htype);
        out.push(self.hlen);
        out.push(self.hops);
        out.extend_from_slice(&self.xid.to_be_bytes());
        out.extend_from_slice(&self.secs.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&self.ciaddr.octets());
        out.extend_from_slice(&self.yiaddr.octets());
        out.extend_from_slice(&self.siaddr.octets());
        out.extend_from_slice(&self.giaddr.octets());
        out.extend_from_slice(&self.chaddr);
        out.extend_from_slice(&self.sname);
        out.extend_from_slice(&self.file);
        out.extend_from_slice(&DHCP_MAGIC_COOKIE);
        self.options.encode_into(&mut out);
        if out.len() < MIN_DHCP_PACKET_LEN {
            out.resize(MIN_DHCP_PACKET_LEN, 0);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{DhcpMessageType, OPT_HOSTNAME};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn round_trip_dhcp_packet(
            op in 1u8..=2u8,
            xid in any::<u32>(),
            flags in any::<u16>(),
            ci in any::<[u8; 4]>(),
            yi in any::<[u8; 4]>(),
            si in any::<[u8; 4]>(),
            mac in any::<[u8; 6]>(),
            hostname in "[A-Za-z0-9-]{1,15}",
        ) {
            let mut chaddr = [0u8; 16];
            chaddr[..6].copy_from_slice(&mac);
            let mut opts = DhcpOptions::new();
            opts.set_message_type(DhcpMessageType::Discover);
            opts.set_str(OPT_HOSTNAME, &hostname);
            let pkt = DhcpPacket {
                op,
                htype: 1,
                hlen: 6,
                hops: 0,
                xid,
                secs: 3,
                flags,
                ciaddr: Ipv4Addr::from(ci),
                yiaddr: Ipv4Addr::from(yi),
                siaddr: Ipv4Addr::from(si),
                giaddr: Ipv4Addr::UNSPECIFIED,
                chaddr,
                sname: [0u8; 64],
                file: [0u8; 128],
                options: opts,
            };
            let encoded = pkt.encode();
            prop_assert!(encoded.len() >= MIN_DHCP_PACKET_LEN);
            let decoded = DhcpPacket::decode(&encoded).unwrap();
            prop_assert_eq!(decoded, pkt);
        }
    }
}
