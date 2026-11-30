//! ProxyDHCP handler (UDP :67 and BINL :4011) per §9.2.6.

use crate::options::{
    build_pxe_vendor_option43, DhcpMessageType, OPT_BOOTFILE_NAME, OPT_CLIENT_UUID, OPT_SERVER_ID,
    OPT_TFTP_SERVER_NAME, OPT_VENDOR_CLASS_ID, OPT_VENDOR_SPECIFIC,
};
use crate::packet::{DhcpPacket, OP_BOOTREQUEST};
use crate::pxe::{classify, select_boot_file};
use std::net::Ipv4Addr;

/// Handles ProxyDHCP `DISCOVER` on port 67.
///
/// Strictly ignores all non-PXE/non-iPXE packets and never assigns an IP (`yiaddr = 0.0.0.0`).
#[must_use]
pub fn handle_proxy_port67(
    req: &DhcpPacket,
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
) -> Option<DhcpPacket> {
    if req.op != OP_BOOTREQUEST {
        return None;
    }
    if req.options.message_type() != Some(DhcpMessageType::Discover) {
        return None;
    }
    let class = classify(req);
    if !(class.is_pxe || class.is_ipxe) {
        return None;
    }
    let boot_file = select_boot_file(&class, bind_ip, http_boot_port, true)?;
    Some(build_proxy_reply(
        req,
        DhcpMessageType::Offer,
        bind_ip,
        &boot_file,
        class.uuid.as_deref(),
    ))
}

/// Handles ProxyDHCP BINL `REQUEST` / `INFORM` on port 4011.
#[must_use]
pub fn handle_proxy_port4011(
    req: &DhcpPacket,
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
) -> Option<DhcpPacket> {
    if req.op != OP_BOOTREQUEST {
        return None;
    }
    match req.options.message_type() {
        Some(DhcpMessageType::Request | DhcpMessageType::Inform) => {}
        _ => return None,
    }
    let class = classify(req);
    if !(class.is_pxe || class.is_ipxe) {
        return None;
    }
    let boot_file = select_boot_file(&class, bind_ip, http_boot_port, true)?;
    Some(build_proxy_reply(
        req,
        DhcpMessageType::Ack,
        bind_ip,
        &boot_file,
        class.uuid.as_deref(),
    ))
}

fn build_proxy_reply(
    req: &DhcpPacket,
    msg_type: DhcpMessageType,
    bind_ip: Ipv4Addr,
    boot_file: &str,
    client_uuid: Option<&[u8]>,
) -> DhcpPacket {
    let mut reply = DhcpPacket::reply_from(req);
    reply.yiaddr = Ipv4Addr::UNSPECIFIED;
    reply.siaddr = bind_ip;
    reply.set_file_str(boot_file);

    reply.options.set_message_type(msg_type);
    reply.options.set_ipv4(OPT_SERVER_ID, bind_ip);
    reply.options.set_str(OPT_VENDOR_CLASS_ID, "PXEClient");
    reply
        .options
        .set(OPT_VENDOR_SPECIFIC, build_pxe_vendor_option43());
    reply
        .options
        .set_str(OPT_TFTP_SERVER_NAME, &bind_ip.to_string());
    reply.options.set_str(OPT_BOOTFILE_NAME, boot_file);
    if let Some(uuid) = client_uuid {
        reply.options.set(OPT_CLIENT_UUID, uuid.to_vec());
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{DhcpOptions, OPT_CLIENT_ARCH, OPT_VENDOR_CLASS_ID};

    fn base_pkt(msg: DhcpMessageType) -> DhcpPacket {
        let mut opts = DhcpOptions::new();
        opts.set_message_type(msg);
        DhcpPacket {
            op: OP_BOOTREQUEST,
            htype: 1,
            hlen: 6,
            hops: 0,
            xid: 0x11223344,
            secs: 0,
            flags: 0x8000,
            ciaddr: Ipv4Addr::UNSPECIFIED,
            yiaddr: Ipv4Addr::UNSPECIFIED,
            siaddr: Ipv4Addr::UNSPECIFIED,
            giaddr: Ipv4Addr::UNSPECIFIED,
            chaddr: [0; 16],
            sname: [0; 64],
            file: [0; 128],
            options: opts,
        }
    }

    #[test]
    fn proxy_ignores_regular_non_pxe_dhcp_packets() {
        let discover = base_pkt(DhcpMessageType::Discover);
        assert!(handle_proxy_port67(&discover, Ipv4Addr::new(172, 30, 1, 18), 8080).is_none());

        let request = base_pkt(DhcpMessageType::Request);
        assert!(handle_proxy_port67(&request, Ipv4Addr::new(172, 30, 1, 18), 8080).is_none());
    }

    #[test]
    fn proxy_replies_to_pxe_discover_and_binl_request() {
        let server = Ipv4Addr::new(172, 30, 1, 18);
        let mut discover = base_pkt(DhcpMessageType::Discover);
        discover
            .options
            .set_str(OPT_VENDOR_CLASS_ID, "PXEClient:Arch:00007:UNDI:003016");
        discover.options.set(OPT_CLIENT_ARCH, vec![0x00, 0x07]);

        let offer = handle_proxy_port67(&discover, server, 8080).unwrap();
        assert_eq!(offer.yiaddr, Ipv4Addr::UNSPECIFIED);
        assert_eq!(offer.siaddr, server);
        assert_eq!(offer.options.message_type(), Some(DhcpMessageType::Offer));
        assert_eq!(
            offer.options.get(OPT_BOOTFILE_NAME).unwrap(),
            b"ipxe.efi"
        );

        let mut req = discover;
        req.options.set_message_type(DhcpMessageType::Request);
        let ack = handle_proxy_port4011(&req, server, 8080).unwrap();
        assert_eq!(ack.options.message_type(), Some(DhcpMessageType::Ack));
        assert_eq!(ack.siaddr, server);
    }
}
