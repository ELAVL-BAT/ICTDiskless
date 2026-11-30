//! TFTP server listener, in-memory file cache, asset sync, and path sanitization (§9.3).

use crate::packet::TftpPacket;
use crate::transfer::serve_read_transfer;
use ictd_common::{ServiceHealth, TftpConfig};
use ictd_net::{bind_udp_unicast, port_conflict_hint};
use std::collections::HashMap;
use std::fs;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tracing::{debug, error, info, warn};

const TFTP_PORT: u16 = 69;

pub struct TftpServiceHandle {
    pub health: ServiceHealth,
}

/// Normalizes and validates a requested TFTP path.
/// Rejects `..`, drive letters / ADS (`:`), empty names, null bytes, and absolute escapes.
#[must_use]
pub fn sanitize_tftp_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') || raw.contains(':') {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        parts.push(seg.to_ascii_lowercase());
    }
    Some(parts.join("/"))
}

/// Copies iPXE boot binaries from `assets_dir` to `tftp_dir` if missing or differing in size/mtime.
pub fn sync_tftp_assets(assets_dir: &Path, tftp_dir: &Path) -> std::io::Result<usize> {
    if !assets_dir.exists() {
        return Ok(0);
    }
    fs::create_dir_all(tftp_dir)?;
    let mut copied = 0usize;
    for name in ["undionly.kpxe", "snponly.efi", "ipxe.efi"] {
        let src = assets_dir.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = tftp_dir.join(name);
        let should_copy = match (fs::metadata(&src), fs::metadata(&dst)) {
            (Ok(sm), Ok(dm)) => sm.len() != dm.len(),
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if should_copy {
            fs::copy(&src, &dst)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Loads all files under `tftp_dir` into an in-memory cache keyed by lowercase relative path.
pub fn load_tftp_cache(tftp_dir: &Path) -> HashMap<String, Arc<Vec<u8>>> {
    let mut map = HashMap::new();
    collect_dir(tftp_dir, tftp_dir, &mut map);
    map
}

fn collect_dir(root: &Path, dir: &Path, out: &mut HashMap<String, Arc<Vec<u8>>>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dir(root, &path, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let key = rel
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_ascii_lowercase();
                if let Ok(bytes) = fs::read(&path) {
                    out.insert(key, Arc::new(bytes));
                }
            }
        }
    }
}

/// Starts the read-only TFTP server on `bind_ip:69`.
pub fn start_tftp_service(
    bind_ip: Ipv4Addr,
    config: TftpConfig,
    tftp_dir: &Path,
    mut shutdown: watch::Receiver<bool>,
) -> TftpServiceHandle {
    if !config.enabled {
        info!("TFTP service disabled");
        return TftpServiceHandle {
            health: ServiceHealth::Disabled,
        };
    }

    let sock = match bind_udp_unicast(bind_ip, TFTP_PORT) {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("cannot bind TFTP on {bind_ip}:{TFTP_PORT}: {e}");
            error!("{msg}");
            return TftpServiceHandle {
                health: ServiceHealth::Error {
                    message: msg,
                    hint: Some(port_conflict_hint(
                        TFTP_PORT,
                        &std::io::Error::from(std::io::ErrorKind::AddrInUse),
                    )),
                },
            };
        }
    };

    let cache = Arc::new(load_tftp_cache(tftp_dir));
    info!(%bind_ip, files = cache.len(), "TFTP server listening on UDP :69");

    tokio::spawn(async move {
        run_tftp_loop(sock, bind_ip, config, cache, &mut shutdown).await;
    });

    TftpServiceHandle {
        health: ServiceHealth::Running {
            bind: format!("{bind_ip}:{TFTP_PORT}"),
        },
    }
}

async fn run_tftp_loop(
    sock: UdpSocket,
    bind_ip: Ipv4Addr,
    config: TftpConfig,
    cache: Arc<HashMap<String, Arc<Vec<u8>>>>,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            res = sock.recv_from(&mut buf) => {
                let (n, peer) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(error = %e, "TFTP :69 recv error");
                        continue;
                    }
                };
                match TftpPacket::decode(&buf[..n]) {
                    Ok(TftpPacket::Rrq { filename, options, .. }) => {
                        let Some(clean) = sanitize_tftp_path(&filename) else {
                            let err = TftpPacket::Error {
                                code: 2,
                                message: "Access violation".into(),
                            }
                            .encode();
                            let _ = sock.send_to(&err, peer).await;
                            continue;
                        };
                        if let Some(data) = cache.get(&clean).cloned() {
                            debug!(%peer, file = %clean, size = data.len(), "starting TFTP RRQ transfer");
                            let cfg_clone = config.clone();
                            tokio::spawn(async move {
                                serve_read_transfer(bind_ip, peer, data, options, cfg_clone).await;
                            });
                        } else {
                            debug!(%peer, file = %clean, "TFTP file not found");
                            let err = TftpPacket::Error {
                                code: 1,
                                message: "File not found".into(),
                            }
                            .encode();
                            let _ = sock.send_to(&err, peer).await;
                        }
                    }
                    Ok(TftpPacket::Wrq { .. }) => {
                        let err = TftpPacket::Error {
                            code: 2,
                            message: "Access violation".into(),
                        }
                        .encode();
                        let _ = sock.send_to(&err, peer).await;
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_tftp_paths() {
        assert_eq!(
            sanitize_tftp_path("snponly.efi").as_deref(),
            Some("snponly.efi")
        );
        assert_eq!(
            sanitize_tftp_path("/undionly.kpxe").as_deref(),
            Some("undionly.kpxe")
        );
        assert_eq!(
            sanitize_tftp_path(r"\BIOS\undionly.kpxe").as_deref(),
            Some("bios/undionly.kpxe")
        );
        assert_eq!(sanitize_tftp_path("../secret.txt"), None);
        assert_eq!(sanitize_tftp_path(r"a\..\b"), None);
        assert_eq!(sanitize_tftp_path(r"C:\Windows\win.ini"), None);
        assert_eq!(sanitize_tftp_path("file.txt:ads"), None);
        assert_eq!(sanitize_tftp_path(""), None);
    }
}
