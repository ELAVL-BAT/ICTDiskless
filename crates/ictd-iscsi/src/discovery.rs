//! RFC 7143 §7 & §13.19 SendTargets Discovery Text request handler.

use crate::opcodes::RejectReason;
use crate::params::{encode_kv_pairs, parse_kv_pairs};
use crate::TargetProvider;
use std::net::Ipv4Addr;

/// Processes a `TextRequest` data segment in a Discovery session and returns encoded response pairs.
pub fn handle_discovery_text(
    data: &[u8],
    peer_ip: Ipv4Addr,
    advertise_ip: Ipv4Addr,
    port: u16,
    provider: &dyn TargetProvider,
) -> Result<Vec<u8>, RejectReason> {
    let pairs = parse_kv_pairs(data).map_err(|_| RejectReason::InvalidPduField)?;
    let mut out: Vec<(String, String)> = Vec::new();

    for (key, val) in pairs {
        if key == "SendTargets" {
            let targets = provider.list_targets_for_ip(peer_ip);
            let addr = format!("{advertise_ip}:{port},1");
            for iqn in targets {
                if val == "All" || val == iqn {
                    out.push(("TargetName".to_string(), iqn));
                    out.push(("TargetAddress".to_string(), addr.clone()));
                }
            }
        } else {
            out.push((key, "NotUnderstood".to_string()));
        }
    }

    Ok(encode_kv_pairs(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ResolvedTarget, TargetAuthError};
    use std::net::SocketAddr;
    use tokio::sync::watch;

    struct MockProvider;
    impl TargetProvider for MockProvider {
        fn list_targets_for_ip(&self, peer_ip: Ipv4Addr) -> Vec<String> {
            if peer_ip == Ipv4Addr::new(10, 0, 0, 5) {
                vec!["iqn.2026-11.id.ictdiskless:client.0001".to_string()]
            } else {
                Vec::new()
            }
        }
        fn resolve_target(
            &self,
            _target_iqn: &str,
            _peer_ip: Ipv4Addr,
        ) -> Result<ResolvedTarget, TargetAuthError> {
            Err(TargetAuthError::NotFound)
        }
        fn on_session_login(
            &self,
            _target_iqn: &str,
            _initiator_iqn: &str,
            _peer: SocketAddr,
            _tsih: u16,
        ) -> watch::Receiver<bool> {
            let (_tx, rx) = watch::channel(false);
            rx
        }
        fn on_session_io(&self, _tsih: u16, _read_bytes: u64, _write_bytes: u64) {}
        fn on_session_logout(&self, _tsih: u16) {}
    }

    #[test]
    fn send_targets_filters_by_peer_ip() {
        let provider = MockProvider;
        let req = encode_kv_pairs(&[("SendTargets", "All"), ("X-Foo", "Bar")]);

        let resp_allowed = handle_discovery_text(
            &req,
            Ipv4Addr::new(10, 0, 0, 5),
            Ipv4Addr::new(10, 0, 0, 1),
            3260,
            &provider,
        )
        .unwrap();
        let kv = parse_kv_pairs(&resp_allowed).unwrap();
        assert_eq!(
            kv,
            vec![
                (
                    "TargetName".into(),
                    "iqn.2026-11.id.ictdiskless:client.0001".into()
                ),
                ("TargetAddress".into(), "10.0.0.1:3260,1".into()),
                ("X-Foo".into(), "NotUnderstood".into()),
            ]
        );

        let resp_other = handle_discovery_text(
            &req,
            Ipv4Addr::new(10, 0, 0, 99),
            Ipv4Addr::new(10, 0, 0, 1),
            3260,
            &provider,
        )
        .unwrap();
        let kv_other = parse_kv_pairs(&resp_other).unwrap();
        assert_eq!(kv_other, vec![("X-Foo".into(), "NotUnderstood".into())]);
    }
}
