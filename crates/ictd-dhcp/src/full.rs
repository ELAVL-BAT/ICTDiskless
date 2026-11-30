//! Full RFC 2131 DHCP server handler (§9.2.5).

use crate::leases::LeaseManager;
use crate::options::{
    build_pxe_vendor_option43, DhcpMessageType, OPT_BOOTFILE_NAME, OPT_CLIENT_UUID, OPT_DNS,
    OPT_LEASE_TIME, OPT_REBINDING_TIME, OPT_RENEWAL_TIME, OPT_ROUTER, OPT_SERVER_ID,
    OPT_SUBNET_MASK, OPT_TFTP_SERVER_NAME, OPT_VENDOR_CLASS_ID, OPT_VENDOR_SPECIFIC,
};
use crate::packet::{DhcpPacket, OP_BOOTREQUEST};
use crate::pxe::{classify, select_boot_file};
use ictd_common::DhcpConfig;
use ictd_db::Database;
use std::net::Ipv4Addr;
use std::sync::Arc;

pub struct FullDhcpHandler {
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
    config: DhcpConfig,
    leases: LeaseManager,
}

impl FullDhcpHandler {
    #[must_use]
    pub fn new(
        bind_ip: Ipv4Addr,
        http_boot_port: u16,
        config: DhcpConfig,
        db: Arc<Database>,
    ) -> Self {
        Self {
            bind_ip,
            http_boot_port,
            config,
            leases: LeaseManager::new(db),
        }
    }

    pub fn handle_packet(&mut self, req: &DhcpPacket) -> Option<(DhcpPacket, &'static str)> {
        if req.op != OP_BOOTREQUEST {
            return None;
        }
        let mac = req.client_mac()?;
        let msg_type = req.options.message_type()?;

        match msg_type {
            DhcpMessageType::Discover => {
                let ip = self.leases.allocate_offer(
                    mac,
                    req.options.requested_ip(),
                    self.config.pool_start,
                    self.config.pool_end,
                    self.config.fixed_ip_per_client,
                )?;
                let reply = self.build_reply(req, DhcpMessageType::Offer, ip, true);
                Some((reply, "dhcp.discover"))
            }
            DhcpMessageType::Request => {
                if let Some(sid) = req.options.server_id() {
                    if sid != self.bind_ip {
                        return None; // Selecting another DHCP server
                    }
                }
                let requested = req
                    .options
                    .requested_ip()
                    .filter(|ip| !ip.is_unspecified())
                    .or_else(|| {
                        if req.ciaddr.is_unspecified() {
                            None
                        } else {
                            Some(req.ciaddr)
                        }
                    });
                let Some(ip) = requested else {
                    return Some((self.build_nak(req), "dhcp.nak"));
                };
                let ok = self.leases.commit_request(
                    mac,
                    ip,
                    self.config.pool_start,
                    self.config.pool_end,
                    self.config.lease_seconds,
                    self.config.fixed_ip_per_client,
                );
                if ok {
                    let reply = self.build_reply(req, DhcpMessageType::Ack, ip, true);
                    Some((reply, "dhcp.ack"))
                } else {
                    Some((self.build_nak(req), "dhcp.nak"))
                }
            }
            DhcpMessageType::Release => {
                self.leases.release(mac);
                None
            }
            DhcpMessageType::Decline => {
                if let Some(ip) = req.options.requested_ip() {
                    self.leases.decline(mac, ip);
                }
                None
            }
            DhcpMessageType::Inform => {
                let reply =
                    self.build_reply(req, DhcpMessageType::Ack, Ipv4Addr::UNSPECIFIED, false);
                Some((reply, "dhcp.ack"))
            }
            DhcpMessageType::Offer | DhcpMessageType::Ack | DhcpMessageType::Nak => None,
        }
    }

    fn build_reply(
        &self,
        req: &DhcpPacket,
        msg_type: DhcpMessageType,
        yiaddr: Ipv4Addr,
        include_lease_timers: bool,
    ) -> DhcpPacket {
        let mut reply = DhcpPacket::reply_from(req);
        reply.yiaddr = yiaddr;
        reply.options.set_message_type(msg_type);
        reply.options.set_ipv4(OPT_SERVER_ID, self.bind_ip);
        reply
            .options
            .set_ipv4(OPT_SUBNET_MASK, self.config.subnet_mask);
        if !self.config.router.is_unspecified() {
            reply.options.set_ipv4(OPT_ROUTER, self.config.router);
        }
        if !self.config.dns.is_empty() {
            reply.options.set_ipv4_list(OPT_DNS, &self.config.dns);
        }
        if include_lease_timers {
            let lease = self.config.lease_seconds;
            reply.options.set_u32(OPT_LEASE_TIME, lease);
            reply.options.set_u32(OPT_RENEWAL_TIME, lease / 2);
            reply
                .options
                .set_u32(OPT_REBINDING_TIME, (lease as u64 * 7 / 8) as u32);
        }

        let class = classify(req);
        if let Some(boot_file) = select_boot_file(&class, self.bind_ip, self.http_boot_port, false)
        {
            reply.siaddr = self.bind_ip;
            reply.set_file_str(&boot_file);
            reply.options.set_str(OPT_VENDOR_CLASS_ID, "PXEClient");
            reply
                .options
                .set(OPT_VENDOR_SPECIFIC, build_pxe_vendor_option43());
            reply
                .options
                .set_str(OPT_TFTP_SERVER_NAME, &self.bind_ip.to_string());
            reply.options.set_str(OPT_BOOTFILE_NAME, &boot_file);
        }
        if let Some(uuid) = class.uuid {
            reply.options.set(OPT_CLIENT_UUID, uuid);
        }
        reply
    }

    fn build_nak(&self, req: &DhcpPacket) -> DhcpPacket {
        let mut reply = DhcpPacket::reply_from(req);
        reply.options.set_message_type(DhcpMessageType::Nak);
        reply.options.set_ipv4(OPT_SERVER_ID, self.bind_ip);
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{DhcpOptions, OPT_CLIENT_ARCH, OPT_REQUESTED_IP, OPT_VENDOR_CLASS_ID};

    #[test]
    fn full_dora_flow_with_pxe_options() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let cfg = DhcpConfig {
            pool_start: Ipv4Addr::new(172, 30, 1, 100),
            pool_end: Ipv4Addr::new(172, 30, 1, 110),
            router: Ipv4Addr::new(172, 30, 1, 1),
            ..Default::default()
        };
        let server = Ipv4Addr::new(172, 30, 1, 18);
        let mut handler = FullDhcpHandler::new(server, 8080, cfg, db);

        let mut chaddr = [0u8; 16];
        chaddr[..6].copy_from_slice(&[0x52, 0x54, 0x00, 0xaa, 0xbb, 0xcc]);

        let mut opts = DhcpOptions::new();
        opts.set_message_type(DhcpMessageType::Discover);
        opts.set_str(OPT_VENDOR_CLASS_ID, "PXEClient:Arch:00000:UNDI:002001");
        opts.set(OPT_CLIENT_ARCH, vec![0x00, 0x00]);
        let disc = DhcpPacket {
            op: OP_BOOTREQUEST,
            htype: 1,
            hlen: 6,
            hops: 0,
            xid: 42,
            secs: 0,
            flags: 0x8000,
            ciaddr: Ipv4Addr::UNSPECIFIED,
            yiaddr: Ipv4Addr::UNSPECIFIED,
            siaddr: Ipv4Addr::UNSPECIFIED,
            giaddr: Ipv4Addr::UNSPECIFIED,
            chaddr,
            sname: [0; 64],
            file: [0; 128],
            options: opts,
        };

        let (offer, _) = handler.handle_packet(&disc).unwrap();
        assert_eq!(offer.yiaddr, Ipv4Addr::new(172, 30, 1, 100));
        assert_eq!(offer.siaddr, server);

        let mut req = disc;
        req.options.set_message_type(DhcpMessageType::Request);
        req.options.set_ipv4(OPT_REQUESTED_IP, offer.yiaddr);
        req.options.set_ipv4(OPT_SERVER_ID, server);

        let (ack, _) = handler.handle_packet(&req).unwrap();
        assert_eq!(ack.options.message_type(), Some(DhcpMessageType::Ack));
        assert_eq!(ack.yiaddr, Ipv4Addr::new(172, 30, 1, 100));
        assert_eq!(
            ack.options.get(OPT_BOOTFILE_NAME).unwrap(),
            b"undionly.kpxe"
        );
    }
}
