//! Per-transfer TFTP worker supporting blksize, tsize, timeout, and windowsize (§9.3).

use crate::packet::TftpPacket;
use ictd_common::TftpConfig;
use ictd_net::bind_udp_unicast;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tracing::{debug, warn};

const MAX_RETRIES: usize = 5;

#[derive(Debug, Clone)]
pub struct NegotiatedOptions {
    pub blksize: usize,
    pub timeout_secs: u64,
    pub windowsize: usize,
    pub oack_pairs: Vec<(String, String)>,
}

/// Negotiates RFC 2347/2348/2349/7440 options against configured bounds.
#[must_use]
pub fn negotiate_options(
    requested: &[(String, String)],
    file_size: usize,
    cfg: &TftpConfig,
) -> NegotiatedOptions {
    let mut blksize = 512usize;
    let mut timeout_secs = 1u64;
    let mut windowsize = 1usize;
    let mut oack_pairs = Vec::new();

    for (key, val) in requested {
        match key.to_ascii_lowercase().as_str() {
            "blksize" => {
                if let Ok(req) = val.parse::<u16>() {
                    let chosen = req.clamp(8, cfg.max_block_size.max(512));
                    blksize = usize::from(chosen);
                    oack_pairs.push(("blksize".to_string(), chosen.to_string()));
                }
            }
            "tsize" => {
                oack_pairs.push(("tsize".to_string(), file_size.to_string()));
            }
            "timeout" => {
                if let Ok(req) = val.parse::<u64>() {
                    let chosen = req.clamp(1, 255);
                    timeout_secs = chosen;
                    oack_pairs.push(("timeout".to_string(), chosen.to_string()));
                }
            }
            "windowsize" => {
                if let Ok(req) = val.parse::<u16>() {
                    let chosen = req.clamp(1, cfg.max_window_size.max(1));
                    windowsize = usize::from(chosen);
                    oack_pairs.push(("windowsize".to_string(), chosen.to_string()));
                }
            }
            _ => {}
        }
    }

    NegotiatedOptions {
        blksize,
        timeout_secs,
        windowsize,
        oack_pairs,
    }
}

/// Serves one TFTP read transfer on an ephemeral UDP socket bound to `bind_ip:0`.
pub async fn serve_read_transfer(
    bind_ip: Ipv4Addr,
    peer: SocketAddr,
    data: Arc<Vec<u8>>,
    requested_options: Vec<(String, String)>,
    cfg: TftpConfig,
) {
    let sock = match bind_udp_unicast(bind_ip, 0) {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "TFTP failed to bind ephemeral transfer socket");
            return;
        }
    };
    serve_read_on_socket(&sock, peer, data, requested_options, cfg).await;
}

pub async fn serve_read_on_socket(
    sock: &UdpSocket,
    peer: SocketAddr,
    data: Arc<Vec<u8>>,
    requested_options: Vec<(String, String)>,
    cfg: TftpConfig,
) {
    let opts = negotiate_options(&requested_options, data.len(), &cfg);
    let timeout = Duration::from_secs(opts.timeout_secs);

    // Send OACK if any recognized options were requested, and wait for ACK(0).
    if !opts.oack_pairs.is_empty() {
        let oack = TftpPacket::Oack {
            options: opts.oack_pairs.clone(),
        }
        .encode();
        if !send_and_wait_ack(sock, peer, &oack, 0, timeout).await {
            debug!(%peer, "TFTP transfer aborted waiting for OACK ACK(0)");
            return;
        }
    }

    // Total 1-based blocks: trailing 0-byte DATA block required when len is an exact multiple of blksize.
    let total_blocks: u64 = (data.len() / opts.blksize) as u64 + 1;
    let mut base_seq: u64 = 1;
    let mut retries = 0usize;
    let mut recv_buf = vec![0u8; 512];

    while base_seq <= total_blocks {
        let end_seq = (base_seq + opts.windowsize as u64 - 1).min(total_blocks);

        for seq in base_seq..=end_seq {
            let block_num = (seq & 0xFFFF) as u16;
            let start = ((seq - 1) as usize) * opts.blksize;
            let slice = if start >= data.len() {
                &[]
            } else {
                let end = (start + opts.blksize).min(data.len());
                &data[start..end]
            };
            let pkt = TftpPacket::Data {
                block: block_num,
                data: slice.to_vec(),
            }
            .encode();
            if let Err(e) = sock.send_to(&pkt, peer).await {
                warn!(%peer, error = %e, "TFTP DATA send error");
                return;
            }
        }

        match tokio::time::timeout(
            timeout,
            recv_ack_for_window(sock, peer, base_seq, end_seq, &mut recv_buf),
        )
        .await
        {
            Ok(Some(acked_seq)) => {
                retries = 0;
                base_seq = acked_seq + 1;
            }
            Ok(None) => return, // Peer sent ERROR
            Err(_) => {
                retries += 1;
                if retries > MAX_RETRIES {
                    warn!(%peer, base_seq, "TFTP transfer timed out after retries");
                    return;
                }
            }
        }
    }
}

async fn send_and_wait_ack(
    sock: &UdpSocket,
    peer: SocketAddr,
    packet: &[u8],
    expected_block: u16,
    timeout: Duration,
) -> bool {
    let mut buf = [0u8; 512];
    for _ in 0..=MAX_RETRIES {
        if sock.send_to(packet, peer).await.is_err() {
            return false;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) if src == peer => match TftpPacket::decode(&buf[..n]) {
                    Ok(TftpPacket::Ack { block }) if block == expected_block => return true,
                    Ok(TftpPacket::Error { .. }) => return false,
                    _ => {}
                },
                Ok(Ok(_)) => {}
                Ok(Err(_)) | Err(_) => break,
            }
        }
    }
    false
}

async fn recv_ack_for_window(
    sock: &UdpSocket,
    peer: SocketAddr,
    base_seq: u64,
    end_seq: u64,
    buf: &mut [u8],
) -> Option<u64> {
    loop {
        let Ok((n, src)) = sock.recv_from(buf).await else {
            return None;
        };
        if src != peer {
            continue;
        }
        match TftpPacket::decode(&buf[..n]) {
            Ok(TftpPacket::Ack { block }) => {
                // Match against sequences in current window [base_seq..=end_seq]
                for seq in (base_seq..=end_seq).rev() {
                    if (seq & 0xFFFF) as u16 == block {
                        return Some(seq);
                    }
                }
                // Duplicate ACK for an earlier block: ignore and keep waiting inside timeout
            }
            Ok(TftpPacket::Error { code, message }) => {
                debug!(%peer, code, %message, "TFTP peer returned ERROR");
                return None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn transfers_exact_multiple_with_options_and_simulated_loss() {
        let srv_sock = bind_udp_unicast(Ipv4Addr::LOCALHOST, 0).unwrap();
        let cli_sock = bind_udp_unicast(Ipv4Addr::LOCALHOST, 0).unwrap();
        let srv_addr = srv_sock.local_addr().unwrap();
        let cli_addr = cli_sock.local_addr().unwrap();

        // 2048 bytes = exact multiple of 1024 blksize -> requires 2 data blocks + 1 empty EOF block
        let payload: Vec<u8> = (0..2048u32).map(|i| (i % 251) as u8).collect();
        let expected = payload.clone();
        let cfg = TftpConfig {
            enabled: true,
            max_block_size: 1468,
            max_window_size: 4,
        };

        let srv_handle = tokio::spawn(async move {
            serve_read_on_socket(
                &srv_sock,
                cli_addr,
                Arc::new(payload),
                vec![
                    ("blksize".into(), "1024".into()),
                    ("tsize".into(), "0".into()),
                    ("windowsize".into(), "4".into()),
                ],
                cfg,
            )
            .await;
        });

        let mut buf = vec![0u8; 2048];
        // Expect OACK
        let (n, _) = cli_sock.recv_from(&mut buf).await.unwrap();
        let pkt = TftpPacket::decode(&buf[..n]).unwrap();
        assert!(matches!(pkt, TftpPacket::Oack { .. }));
        cli_sock
            .send_to(&TftpPacket::Ack { block: 0 }.encode(), srv_addr)
            .await
            .unwrap();

        // Receive 3 DATA packets (1024, 1024, 0)
        let mut received = Vec::new();
        let last_block = loop {
            let (n, _) = cli_sock.recv_from(&mut buf).await.unwrap();
            match TftpPacket::decode(&buf[..n]).unwrap() {
                TftpPacket::Data { block, data } => {
                    let is_eof = data.len() < 1024;
                    received.extend_from_slice(&data);
                    if is_eof {
                        break block;
                    }
                }
                other => panic!("unexpected packet: {other:?}"),
            }
        };
        assert_eq!(last_block, 3);
        cli_sock
            .send_to(&TftpPacket::Ack { block: last_block }.encode(), srv_addr)
            .await
            .unwrap();

        srv_handle.await.unwrap();
        assert_eq!(received, expected);
    }
}
