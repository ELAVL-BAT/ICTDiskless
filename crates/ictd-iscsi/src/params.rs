//! RFC 7143 §6 & §13 Text `key=value\0` codec and operational parameter negotiation.

use ictd_common::IscsiConfig;
use thiserror::Error;

/// Supported iSCSI header/data digest algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DigestKind {
    #[default]
    None,
    Crc32c,
}

impl DigestKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Crc32c => "CRC32C",
        }
    }

    #[must_use]
    pub const fn is_crc32c(self) -> bool {
        matches!(self, Self::Crc32c)
    }
}

/// Errors parsing or negotiating iSCSI text parameters.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParamError {
    #[error("invalid UTF-8 in text parameter segment")]
    InvalidUtf8,
    #[error("malformed key=value entry: {0}")]
    MalformedEntry(String),
    #[error("invalid numeric value for {key}: {value}")]
    InvalidNumber { key: String, value: String },
    #[error("invalid boolean value for {key}: {value}")]
    InvalidBool { key: String, value: String },
    #[error("digest negotiation rejected for {0}")]
    DigestRejected(String),
}

/// Negotiated session/connection operational parameters (RFC 7143 §13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedParams {
    pub header_digest: DigestKind,
    pub data_digest: DigestKind,
    pub max_connections: u32,
    pub initial_r2t: bool,
    pub immediate_data: bool,
    /// Our target MRDSL (declarative, sent to initiator).
    pub max_recv_data_segment_length_target: u32,
    /// Initiator's MRDSL (declarative from initiator, default 8192 per RFC 7143 §13.12).
    pub max_recv_data_segment_length_initiator: u32,
    pub max_burst_length: u32,
    pub first_burst_length: u32,
    pub default_time2wait: u32,
    pub default_time2retain: u32,
    pub max_outstanding_r2t: u32,
    pub data_pdu_in_order: bool,
    pub data_sequence_in_order: bool,
    pub error_recovery_level: u32,
    pub if_marker: bool,
    pub of_marker: bool,
    pub target_portal_group_tag: u16,
    pub target_alias: String,
    /// Internal tracking: whether we have already declared our target MRDSL.
    declared_mrdsl: bool,
    /// Internal tracking: whether we have already declared TargetAlias.
    declared_alias: bool,
}

impl NegotiatedParams {
    /// Initializes operational defaults from `IscsiConfig`.
    #[must_use]
    pub fn from_config(config: &IscsiConfig, target_alias: String) -> Self {
        let max_burst = config.max_burst_length.max(512);
        let first_burst = config.first_burst_length.clamp(512, max_burst);
        Self {
            header_digest: DigestKind::None,
            data_digest: DigestKind::None,
            max_connections: 1,
            initial_r2t: true,
            immediate_data: true,
            max_recv_data_segment_length_target: config.max_recv_data_segment_length.max(512),
            max_recv_data_segment_length_initiator: 8192,
            max_burst_length: max_burst,
            first_burst_length: first_burst,
            default_time2wait: 2,
            default_time2retain: 20,
            max_outstanding_r2t: 1,
            data_pdu_in_order: true,
            data_sequence_in_order: true,
            error_recovery_level: 0,
            if_marker: false,
            of_marker: false,
            target_portal_group_tag: 1,
            target_alias,
            declared_mrdsl: false,
            declared_alias: false,
        }
    }
}

/// Parses NUL-delimited `key=value\0` pairs from a Login or Text PDU data segment.
pub fn parse_kv_pairs(data: &[u8]) -> Result<Vec<(String, String)>, ParamError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let text = std::str::from_utf8(data).map_err(|_| ParamError::InvalidUtf8)?;
    let mut pairs = Vec::new();
    for entry in text.split('\0') {
        if entry.is_empty() {
            continue;
        }
        let Some((k, v)) = entry.split_once('=') else {
            return Err(ParamError::MalformedEntry(entry.to_string()));
        };
        if k.is_empty() {
            return Err(ParamError::MalformedEntry(entry.to_string()));
        }
        pairs.push((k.to_string(), v.to_string()));
    }
    Ok(pairs)
}

/// Encodes `(key, value)` pairs into NUL-delimited `key=value\0` bytes.
#[must_use]
pub fn encode_kv_pairs<K: AsRef<str>, V: AsRef<str>>(pairs: &[(K, V)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in pairs {
        out.extend_from_slice(k.as_ref().as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_ref().as_bytes());
        out.push(0);
    }
    out
}

fn parse_yes_no(key: &str, val: &str) -> Result<bool, ParamError> {
    match val {
        "Yes" => Ok(true),
        "No" => Ok(false),
        _ => Err(ParamError::InvalidBool {
            key: key.to_string(),
            value: val.to_string(),
        }),
    }
}

fn parse_u32_param(key: &str, val: &str) -> Result<u32, ParamError> {
    val.parse::<u32>().map_err(|_| ParamError::InvalidNumber {
        key: key.to_string(),
        value: val.to_string(),
    })
}

fn pick_digest(offered: &str) -> Option<DigestKind> {
    for candidate in offered.split(',').map(str::trim) {
        match candidate {
            "None" => return Some(DigestKind::None),
            "CRC32C" => return Some(DigestKind::Crc32c),
            _ => {}
        }
    }
    None
}

/// Negotiates operational parameters from initiator `pairs` in LoginOperational stage.
///
/// Login-identification keys (`InitiatorName`, `InitiatorAlias`, `SessionType`,
/// `TargetName`, `AuthMethod`, `CHAP_*`) are ignored here because they are handled
/// by the login state machine. Any unknown operational key produces `<key>=NotUnderstood`.
pub fn negotiate_operational(
    params: &mut NegotiatedParams,
    config: &IscsiConfig,
    pairs: &[(String, String)],
    is_normal_session: bool,
) -> Result<Vec<(String, String)>, ParamError> {
    let mut responses: Vec<(String, String)> = Vec::new();
    let mut offered_first_burst = false;

    for (key, val) in pairs {
        match key.as_str() {
            // Login / security keys handled outside operational negotiation
            "InitiatorName" | "InitiatorAlias" | "SessionType" | "TargetName" | "AuthMethod"
            | "CHAP_A" | "CHAP_I" | "CHAP_C" | "CHAP_N" | "CHAP_R" => {}

            "HeaderDigest" => {
                if let Some(d) = pick_digest(val) {
                    params.header_digest = d;
                    responses.push((key.clone(), d.as_str().to_string()));
                } else {
                    responses.push((key.clone(), "Reject".to_string()));
                    return Err(ParamError::DigestRejected(key.clone()));
                }
            }
            "DataDigest" => {
                if let Some(d) = pick_digest(val) {
                    params.data_digest = d;
                    responses.push((key.clone(), d.as_str().to_string()));
                } else {
                    responses.push((key.clone(), "Reject".to_string()));
                    return Err(ParamError::DigestRejected(key.clone()));
                }
            }
            "MaxConnections" => {
                let _ = parse_u32_param(key, val)?;
                params.max_connections = 1;
                responses.push((key.clone(), "1".to_string()));
            }
            "InitialR2T" => {
                let _theirs = parse_yes_no(key, val)?;
                // Target requires InitialR2T=Yes (OR -> always Yes).
                params.initial_r2t = true;
                responses.push((key.clone(), "Yes".to_string()));
            }
            "ImmediateData" => {
                let theirs = parse_yes_no(key, val)?;
                // AND with target capability (Yes).
                params.immediate_data = theirs;
                responses.push((
                    key.clone(),
                    if params.immediate_data { "Yes" } else { "No" }.to_string(),
                ));
            }
            "MaxRecvDataSegmentLength" => {
                let theirs = parse_u32_param(key, val)?;
                params.max_recv_data_segment_length_initiator = theirs.clamp(512, 16_777_215);
                // Declarative: do NOT echo theirs; declare ours once below.
            }
            "MaxBurstLength" => {
                let theirs = parse_u32_param(key, val)?;
                let negotiated = theirs.min(config.max_burst_length).max(512);
                params.max_burst_length = negotiated;
                responses.push((key.clone(), negotiated.to_string()));
            }
            "FirstBurstLength" => {
                let theirs = parse_u32_param(key, val)?;
                let negotiated = theirs
                    .min(config.first_burst_length)
                    .min(params.max_burst_length)
                    .max(512);
                params.first_burst_length = negotiated;
                offered_first_burst = true;
                responses.push((key.clone(), negotiated.to_string()));
            }
            "DefaultTime2Wait" => {
                let theirs = parse_u32_param(key, val)?;
                let negotiated = theirs.max(2);
                params.default_time2wait = negotiated;
                responses.push((key.clone(), negotiated.to_string()));
            }
            "DefaultTime2Retain" => {
                let theirs = parse_u32_param(key, val)?;
                let negotiated = theirs.min(20);
                params.default_time2retain = negotiated;
                responses.push((key.clone(), negotiated.to_string()));
            }
            "MaxOutstandingR2T" => {
                let _ = parse_u32_param(key, val)?;
                params.max_outstanding_r2t = 1;
                responses.push((key.clone(), "1".to_string()));
            }
            "DataPDUInOrder" => {
                let _ = parse_yes_no(key, val)?;
                params.data_pdu_in_order = true;
                responses.push((key.clone(), "Yes".to_string()));
            }
            "DataSequenceInOrder" => {
                let _ = parse_yes_no(key, val)?;
                params.data_sequence_in_order = true;
                responses.push((key.clone(), "Yes".to_string()));
            }
            "ErrorRecoveryLevel" => {
                let _ = parse_u32_param(key, val)?;
                params.error_recovery_level = 0;
                responses.push((key.clone(), "0".to_string()));
            }
            "IFMarker" => {
                let _ = parse_yes_no(key, val)?;
                params.if_marker = false;
                responses.push((key.clone(), "No".to_string()));
            }
            "OFMarker" => {
                let _ = parse_yes_no(key, val)?;
                params.of_marker = false;
                responses.push((key.clone(), "No".to_string()));
            }
            "IFMarkInt" | "OFMarkInt" => {
                responses.push((key.clone(), "Irrelevant".to_string()));
            }
            "TaskReporting" => {
                let offered: Vec<&str> = val.split(',').map(str::trim).collect();
                let picked = if offered.contains(&"RFC3720") {
                    "RFC3720"
                } else {
                    "Reject"
                };
                responses.push((key.clone(), picked.to_string()));
            }
            _ => {
                responses.push((key.clone(), "NotUnderstood".to_string()));
            }
        }
    }

    // Re-enforce FirstBurstLength <= MaxBurstLength regardless of key ordering.
    if params.first_burst_length > params.max_burst_length {
        params.first_burst_length = params.max_burst_length;
        if offered_first_burst {
            for (k, v) in &mut responses {
                if k == "FirstBurstLength" {
                    *v = params.first_burst_length.to_string();
                }
            }
        }
    }

    if !params.declared_mrdsl {
        params.declared_mrdsl = true;
        responses.push((
            "MaxRecvDataSegmentLength".to_string(),
            params.max_recv_data_segment_length_target.to_string(),
        ));
    }

    if is_normal_session && !params.declared_alias && !params.target_alias.is_empty() {
        params.declared_alias = true;
        responses.push(("TargetAlias".to_string(), params.target_alias.clone()));
    }

    Ok(responses)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_round_trip() {
        let pairs = vec![
            ("InitiatorName", "iqn.2026-11.id.ictdiskless:initiator.1"),
            ("SessionType", "Normal"),
            ("TargetName", "iqn.2026-11.id.ictdiskless:client.0001"),
        ];
        let encoded = encode_kv_pairs(&pairs);
        let decoded = parse_kv_pairs(&encoded).unwrap();
        let expected: Vec<(String, String)> = pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn operational_negotiation_follows_rfc7143_rules() {
        let cfg = IscsiConfig::default();
        let mut params = NegotiatedParams::from_config(&cfg, "LAB1-PC01".to_string());
        let offered = vec![
            ("HeaderDigest".into(), "CRC32C,None".into()),
            ("DataDigest".into(), "None,CRC32C".into()),
            ("MaxConnections".into(), "4".into()),
            ("InitialR2T".into(), "No".into()),
            ("ImmediateData".into(), "Yes".into()),
            ("MaxRecvDataSegmentLength".into(), "65536".into()),
            ("FirstBurstLength".into(), "524288".into()),
            ("MaxBurstLength".into(), "131072".into()),
            ("DefaultTime2Wait".into(), "0".into()),
            ("DefaultTime2Retain".into(), "60".into()),
            ("MaxOutstandingR2T".into(), "8".into()),
            ("DataPDUInOrder".into(), "No".into()),
            ("DataSequenceInOrder".into(), "No".into()),
            ("ErrorRecoveryLevel".into(), "2".into()),
            ("IFMarker".into(), "Yes".into()),
            ("OFMarker".into(), "Yes".into()),
            ("X-CustomVendorKey".into(), "123".into()),
        ];

        let resp = negotiate_operational(&mut params, &cfg, &offered, true).unwrap();
        let map: std::collections::HashMap<String, String> = resp.into_iter().collect();

        assert_eq!(map["HeaderDigest"], "CRC32C");
        assert_eq!(map["DataDigest"], "None");
        assert_eq!(map["MaxConnections"], "1");
        assert_eq!(map["InitialR2T"], "Yes");
        assert_eq!(map["ImmediateData"], "Yes");
        assert_eq!(map["MaxBurstLength"], "131072");
        assert_eq!(map["FirstBurstLength"], "131072");
        assert_eq!(map["DefaultTime2Wait"], "2");
        assert_eq!(map["DefaultTime2Retain"], "20");
        assert_eq!(map["MaxOutstandingR2T"], "1");
        assert_eq!(map["DataPDUInOrder"], "Yes");
        assert_eq!(map["DataSequenceInOrder"], "Yes");
        assert_eq!(map["ErrorRecoveryLevel"], "0");
        assert_eq!(map["IFMarker"], "No");
        assert_eq!(map["OFMarker"], "No");
        assert_eq!(map["X-CustomVendorKey"], "NotUnderstood");
        assert_eq!(
            map["MaxRecvDataSegmentLength"],
            cfg.max_recv_data_segment_length.to_string()
        );
        assert_eq!(map["TargetAlias"], "LAB1-PC01");
        assert_eq!(params.max_recv_data_segment_length_initiator, 65536);
        assert_eq!(params.header_digest, DigestKind::Crc32c);
        assert_eq!(params.data_digest, DigestKind::None);
    }

    #[test]
    fn unsupported_digest_rejects() {
        let cfg = IscsiConfig::default();
        let mut params = NegotiatedParams::from_config(&cfg, String::new());
        let offered = vec![("HeaderDigest".into(), "SHA256".into())];
        let err = negotiate_operational(&mut params, &cfg, &offered, false).unwrap_err();
        assert_eq!(err, ParamError::DigestRejected("HeaderDigest".into()));
    }

    #[test]
    fn handles_microsoft_iscsi_initiator_parameters() {
        let cfg = IscsiConfig::default();
        let mut params = NegotiatedParams::from_config(&cfg, "VMLAB-01".to_string());
        let offered = vec![
            ("HeaderDigest".into(), "None".into()),
            ("DataDigest".into(), "None".into()),
            ("InitialR2T".into(), "No".into()),
            ("ImmediateData".into(), "Yes".into()),
            ("MaxRecvDataSegmentLength".into(), "65536".into()),
            ("DefaultTime2Wait".into(), "0".into()),
            ("DefaultTime2Retain".into(), "0".into()),
            ("IFMarker".into(), "No".into()),
            ("OFMarker".into(), "No".into()),
            ("IFMarkInt".into(), "Irrelevant".into()),
            ("OFMarkInt".into(), "1024~2048".into()),
            ("TaskReporting".into(), "RFC3720".into()),
        ];

        let resp = negotiate_operational(&mut params, &cfg, &offered, true).unwrap();
        let map: std::collections::HashMap<String, String> = resp.into_iter().collect();
        assert_eq!(map["IFMarkInt"], "Irrelevant");
        assert_eq!(map["OFMarkInt"], "Irrelevant");
        assert_eq!(map["TaskReporting"], "RFC3720");
        assert_eq!(map["DefaultTime2Wait"], "2");
        assert_eq!(map["DefaultTime2Retain"], "0");
    }
}
