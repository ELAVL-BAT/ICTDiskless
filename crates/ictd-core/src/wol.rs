//! Wake-on-LAN (WOL) magic packet sender (UDP port 9).

use ictd_common::Mac;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};

/// Builds the 102-byte Wake-on-LAN magic packet (`6 x 0xFF` + `16 x MAC`).
#[must_use]
pub fn build_magic_packet(mac: Mac) -> [u8; 102] {
    let mut pkt = [0xFFu8; 102];
    let m = mac.as_bytes();
    for i in 0..16 {
        let start = 6 + i * 6;
        pkt[start..start + 6].copy_from_slice(m);
    }
    pkt
}

/// Sends a Wake-on-LAN magic packet to the lab broadcast address from `bind_ip`.
pub fn send_wol(bind_ip: Ipv4Addr, mac: Mac) -> std::io::Result<()> {
    let pkt = build_magic_packet(mac);
    let sock = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(bind_ip, 0)))?;
    sock.set_broadcast(true)?;
    sock.send_to(
        &pkt,
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 9)),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_wol_magic_packet() {
        let mac = Mac::parse("52-54-00-12-34-56").unwrap();
        let pkt = build_magic_packet(mac);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        for i in 0..16 {
            let start = 6 + i * 6;
            assert_eq!(&pkt[start..start + 6], mac.as_bytes());
        }
    }
}
