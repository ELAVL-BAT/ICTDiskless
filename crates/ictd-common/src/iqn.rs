//! iSCSI Qualified Name (IQN) formatting helpers per §9.4.4.

use crate::mac::Mac;

/// Formats the target IQN for a registered client: `<prefix>:client.<id:04>`.
#[must_use]
pub fn target_client_iqn(prefix: &str, client_id: i64) -> String {
    format!("{prefix}:client.{client_id:04}")
}

/// Formats the target IQN for an image install/edit session: `<prefix>:session.<session_id>`.
#[must_use]
pub fn target_session_iqn(prefix: &str, session_id: i64) -> String {
    format!("{prefix}:session.{session_id}")
}

/// Formats the initiator IQN for a client MAC address: `<prefix>:initiator.<macraw>`.
#[must_use]
pub fn initiator_iqn(prefix: &str, mac: Mac) -> String {
    format!("{prefix}:initiator.{}", mac.to_raw_hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_iqns_as_specified() {
        let mac = Mac::parse("52-54-00-12-34-56").unwrap();
        assert_eq!(
            target_client_iqn("iqn.2026-11.id.ictdiskless", 7),
            "iqn.2026-11.id.ictdiskless:client.0007"
        );
        assert_eq!(
            target_session_iqn("iqn.2026-11.id.ictdiskless", 12),
            "iqn.2026-11.id.ictdiskless:session.12"
        );
        assert_eq!(
            initiator_iqn("iqn.2026-11.id.ictdiskless", mac),
            "iqn.2026-11.id.ictdiskless:initiator.525400123456"
        );
    }
}
