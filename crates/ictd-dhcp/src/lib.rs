//! DHCP and ProxyDHCP server implementation (RFC 2131, RFC 2132, RFC 4578).

#![forbid(unsafe_code)]

pub mod full;
pub mod leases;
pub mod options;
pub mod packet;
pub mod proxy;
pub mod pxe;

use full::FullDhcpHandler;
use ictd_common::{DhcpConfig, DhcpMode, FirmwareKind, Mac, ServiceHealth};
use ictd_db::Database;
use ictd_net::{bind_dhcp_socket, port_conflict_hint};
use packet::DhcpPacket;
use parking_lot::Mutex;
use pxe::{classify, ClientArch};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tracing::{debug, error, info, warn};

/// Event emitted to `ClientManager` when a PXE/DHCP client packet is processed.
#[derive(Debug, Clone)]
pub struct DhcpBootEvent {
    pub mac: Mac,
    pub firmware: Option<FirmwareKind>,
    pub kind: &'static str,
}

/// Handle returned by [`start_dhcp_service`] to monitor health and wait for shutdown.
pub struct DhcpServiceHandle {
    pub health: ServiceHealth,
}

/// Starts the DHCP / ProxyDHCP service according to `config.mode`.
pub fn start_dhcp_service(
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
    config: DhcpConfig,
    db: Arc<Database>,
    event_tx: mpsc::UnboundedSender<DhcpBootEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> DhcpServiceHandle {
    match config.mode {
        DhcpMode::Off => {
            info!("DHCP service disabled (mode = off)");
            DhcpServiceHandle {
                health: ServiceHealth::Disabled,
            }
        }
        DhcpMode::Proxy => {
            let sock67 = match bind_dhcp_socket(bind_ip, 67) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    let msg = format!("cannot bind ProxyDHCP on {bind_ip}:67: {e}");
                    error!("{msg}");
                    return DhcpServiceHandle {
                        health: ServiceHealth::Error {
                            message: msg,
                            hint: Some(port_conflict_hint(
                                67,
                                &std::io::Error::from(std::io::ErrorKind::AddrInUse),
                            )),
                        },
                    };
                }
            };
            let sock4011 = match bind_dhcp_socket(bind_ip, 4011) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    let msg = format!("cannot bind ProxyDHCP BINL on {bind_ip}:4011: {e}");
                    error!("{msg}");
                    return DhcpServiceHandle {
                        health: ServiceHealth::Error {
                            message: msg,
                            hint: Some(port_conflict_hint(
                                4011,
                                &std::io::Error::from(std::io::ErrorKind::AddrInUse),
                            )),
                        },
                    };
                }
            };

            info!(%bind_ip, "ProxyDHCP service listening on UDP :67 and :4011");

            let mut sd1 = shutdown.clone();
            let ev1 = event_tx.clone();
            tokio::spawn(async move {
                run_proxy_67_loop(sock67, bind_ip, http_boot_port, ev1, &mut sd1).await;
            });

            tokio::spawn(async move {
                run_proxy_4011_loop(sock4011, bind_ip, http_boot_port, event_tx, &mut shutdown)
                    .await;
            });

            DhcpServiceHandle {
                health: ServiceHealth::Running {
                    bind: format!("{bind_ip}:67,4011 (proxy)"),
                },
            }
        }
        DhcpMode::Full => {
            let sock67 = match bind_dhcp_socket(bind_ip, 67) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    let msg = format!("cannot bind full DHCP on {bind_ip}:67: {e}");
                    error!("{msg}");
                    return DhcpServiceHandle {
                        health: ServiceHealth::Error {
                            message: msg,
                            hint: Some(port_conflict_hint(
                                67,
                                &std::io::Error::from(std::io::ErrorKind::AddrInUse),
                            )),
                        },
                    };
                }
            };

            info!(%bind_ip, "Full DHCP service listening on UDP :67");
            let handler = Arc::new(Mutex::new(FullDhcpHandler::new(
                bind_ip,
                http_boot_port,
                config,
                db,
            )));
            tokio::spawn(async move {
                run_full_67_loop(sock67, handler, event_tx, &mut shutdown).await;
            });

            DhcpServiceHandle {
                health: ServiceHealth::Running {
                    bind: format!("{bind_ip}:67 (full)"),
                },
            }
        }
    }
}

async fn run_proxy_67_loop(
    sock: Arc<UdpSocket>,
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
    event_tx: mpsc::UnboundedSender<DhcpBootEvent>,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            res = sock.recv_from(&mut buf) => {
                let (len, src) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(error = %e, "ProxyDHCP :67 recv error");
                        continue;
                    }
                };
                let pkt = match DhcpPacket::decode(&buf[..len]) {
                    Ok(p) => p,
                    Err(e) => {
                        debug!(%src, error = %e, "ignoring malformed DHCP packet on :67");
                        continue;
                    }
                };
                if let Some(reply) = proxy::handle_proxy_port67(&pkt, bind_ip, http_boot_port) {
                    emit_boot_event(&pkt, "dhcp.offer", &event_tx);
                    let target = choose_reply_addr(&pkt, src);
                    let raw = reply.encode();
                    if let Err(e) = sock.send_to(&raw, target).await {
                        warn!(%target, error = %e, "ProxyDHCP :67 send failed");
                    }
                }
            }
        }
    }
}

async fn run_proxy_4011_loop(
    sock: Arc<UdpSocket>,
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
    event_tx: mpsc::UnboundedSender<DhcpBootEvent>,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            res = sock.recv_from(&mut buf) => {
                let (len, src) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(error = %e, "ProxyDHCP :4011 recv error");
                        continue;
                    }
                };
                let pkt = match DhcpPacket::decode(&buf[..len]) {
                    Ok(p) => p,
                    Err(e) => {
                        debug!(%src, error = %e, "ignoring malformed DHCP packet on :4011");
                        continue;
                    }
                };
                if let Some(reply) = proxy::handle_proxy_port4011(&pkt, bind_ip, http_boot_port) {
                    emit_boot_event(&pkt, "dhcp.ack", &event_tx);
                    let raw = reply.encode();
                    if let Err(e) = sock.send_to(&raw, src).await {
                        warn!(%src, error = %e, "ProxyDHCP :4011 send failed");
                    }
                }
            }
        }
    }
}

async fn run_full_67_loop(
    sock: Arc<UdpSocket>,
    handler: Arc<Mutex<FullDhcpHandler>>,
    event_tx: mpsc::UnboundedSender<DhcpBootEvent>,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            res = sock.recv_from(&mut buf) => {
                let (len, src) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(error = %e, "Full DHCP :67 recv error");
                        continue;
                    }
                };
                let pkt = match DhcpPacket::decode(&buf[..len]) {
                    Ok(p) => p,
                    Err(e) => {
                        debug!(%src, error = %e, "ignoring malformed DHCP packet");
                        continue;
                    }
                };
                let outcome = {
                    let mut guard = handler.lock();
                    guard.handle_packet(&pkt)
                };
                if let Some((reply, event_kind)) = outcome {
                    emit_boot_event(&pkt, event_kind, &event_tx);
                    let target = choose_reply_addr(&pkt, src);
                    let raw = reply.encode();
                    if let Err(e) = sock.send_to(&raw, target).await {
                        warn!(%target, error = %e, "Full DHCP :67 send failed");
                    }
                }
            }
        }
    }
}

fn choose_reply_addr(req: &DhcpPacket, src: SocketAddr) -> SocketAddr {
    if !req.giaddr.is_unspecified() {
        SocketAddr::V4(SocketAddrV4::new(req.giaddr, 67))
    } else if req.is_broadcast_reply() {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 68))
    } else if !req.ciaddr.is_unspecified() {
        SocketAddr::V4(SocketAddrV4::new(req.ciaddr, 68))
    } else {
        match src {
            SocketAddr::V4(v4) if !v4.ip().is_unspecified() => {
                SocketAddr::V4(SocketAddrV4::new(*v4.ip(), 68))
            }
            _ => SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 68)),
        }
    }
}

fn emit_boot_event(
    pkt: &DhcpPacket,
    kind: &'static str,
    event_tx: &mpsc::UnboundedSender<DhcpBootEvent>,
) {
    let class = classify(pkt);
    if !(class.is_pxe || class.is_ipxe) {
        return;
    }
    if let Some(mac) = pkt.client_mac() {
        let firmware = match class.arch {
            Some(ClientArch::Bios) => Some(FirmwareKind::Bios),
            Some(ClientArch::EfiX64 | ClientArch::EfiX64Http) => Some(FirmwareKind::Uefi),
            _ => None,
        };
        let _ = event_tx.send(DhcpBootEvent {
            mac,
            firmware,
            kind,
        });
    }
}
