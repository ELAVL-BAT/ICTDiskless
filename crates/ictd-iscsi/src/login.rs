//! RFC 7143 §6 & §11.10-11.11 iSCSI Login state machine and MD5 CHAP authentication.

use crate::opcodes::{LoginStage, LoginStatus};
use crate::params::{encode_kv_pairs, negotiate_operational, parse_kv_pairs, NegotiatedParams};
use crate::pdu::{LoginReqPdu, LoginRespPdu};
use crate::{ResolvedTarget, TargetAuthError, TargetProvider};
use ictd_common::IscsiConfig;
use rand::RngCore;
use std::net::Ipv4Addr;

const MAX_PENDING_TEXT_BYTES: usize = 64 * 1024;

/// Negotiated session type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    Discovery,
    Normal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AuthState {
    Initial,
    ChapAlgorithmWait,
    ChapResponseWait { chap_id: u8, challenge: [u8; 16] },
    Authenticated,
}

/// Completed login state handed off to the Full-Feature connection loop.
pub struct CompletedLogin {
    pub session_type: SessionType,
    pub initiator_name: String,
    pub target_iqn: Option<String>,
    pub resolved: Option<ResolvedTarget>,
    pub params: NegotiatedParams,
    pub isid: [u8; 6],
    pub tsih: u16,
    pub cid: u16,
    pub exp_cmd_sn: u32,
    pub stat_sn: u32,
}

/// Step result from `LoginStateMachine::handle_request`.
pub enum LoginStep {
    /// Send this intermediate Login Response and await the next Login Request.
    Continue(LoginRespPdu),
    /// Send this final Login Response (error status) and close the connection.
    Failed(LoginRespPdu),
    /// Send this final Login Response (success, NSG=3) and enter Full-Feature phase.
    Complete(LoginRespPdu, Box<CompletedLogin>),
}

/// Stateful per-connection iSCSI Login processor.
pub struct LoginStateMachine<'a> {
    config: &'a IscsiConfig,
    provider: &'a dyn TargetProvider,
    peer_ip: Ipv4Addr,
    initialized: bool,
    stage: LoginStage,
    auth_state: AuthState,
    session_type: SessionType,
    initiator_name: String,
    target_iqn: Option<String>,
    resolved: Option<ResolvedTarget>,
    params: NegotiatedParams,
    isid: [u8; 6],
    cid: u16,
    exp_cmd_sn: u32,
    stat_sn: u32,
    sent_tpgt: bool,
    pending_text: Vec<u8>,
}

impl<'a> LoginStateMachine<'a> {
    #[must_use]
    pub fn new(
        config: &'a IscsiConfig,
        provider: &'a dyn TargetProvider,
        peer_ip: Ipv4Addr,
    ) -> Self {
        Self {
            config,
            provider,
            peer_ip,
            initialized: false,
            stage: LoginStage::SecurityNegotiation,
            auth_state: AuthState::Initial,
            session_type: SessionType::Normal,
            initiator_name: String::new(),
            target_iqn: None,
            resolved: None,
            params: NegotiatedParams::from_config(config, String::new()),
            isid: [0u8; 6],
            cid: 0,
            exp_cmd_sn: 0,
            stat_sn: 0,
            sent_tpgt: false,
            pending_text: Vec::new(),
        }
    }

    /// Processes an incoming `LoginReqPdu`, returning the next `LoginStep`.
    pub fn handle_request<F>(&mut self, req: &LoginReqPdu, alloc_tsih: F) -> LoginStep
    where
        F: FnOnce() -> u16,
    {
        if self.pending_text.len() + req.data.len() > MAX_PENDING_TEXT_BYTES {
            return LoginStep::Failed(self.error_resp(req, LoginStatus::INITIATOR_ERROR));
        }
        self.pending_text.extend_from_slice(&req.data);

        if req.cont {
            return LoginStep::Continue(self.build_resp(
                req,
                false,
                req.csg,
                req.csg,
                0,
                LoginStatus::SUCCESS,
                Vec::new(),
                false,
            ));
        }

        let raw_text = std::mem::take(&mut self.pending_text);
        let kv = match parse_kv_pairs(&raw_text) {
            Ok(kv) => kv,
            Err(_) => return LoginStep::Failed(self.error_resp(req, LoginStatus::INITIATOR_ERROR)),
        };

        if !self.initialized {
            if let Some(err_status) = self.initialize_session(req, &kv) {
                return LoginStep::Failed(self.error_resp(req, err_status));
            }
        } else if req.csg != self.stage {
            return LoginStep::Failed(self.error_resp(req, LoginStatus::INVALID_DURING_LOGIN));
        }

        match self.stage {
            LoginStage::SecurityNegotiation => self.step_security(req, &kv, alloc_tsih),
            LoginStage::LoginOperationalNegotiation => self.step_operational(req, &kv, alloc_tsih),
            LoginStage::FullFeaturePhase => {
                LoginStep::Failed(self.error_resp(req, LoginStatus::INVALID_DURING_LOGIN))
            }
        }
    }

    fn initialize_session(
        &mut self,
        req: &LoginReqPdu,
        kv: &[(String, String)],
    ) -> Option<LoginStatus> {
        if req.version_min > 0 {
            return Some(LoginStatus::UNSUPPORTED_VERSION);
        }

        let Some(initiator_name) = find_kv(kv, "InitiatorName").filter(|v| !v.is_empty()) else {
            return Some(LoginStatus::MISSING_PARAMETER);
        };
        self.initiator_name = initiator_name.to_string();

        let session_type = match find_kv(kv, "SessionType") {
            None | Some("Normal") => SessionType::Normal,
            Some("Discovery") => SessionType::Discovery,
            Some(_) => return Some(LoginStatus::SESSION_TYPE_NOT_SUPPORTED),
        };
        self.session_type = session_type;
        self.isid = req.isid;
        self.cid = req.cid;
        self.exp_cmd_sn = req.cmd_sn;

        if session_type == SessionType::Normal {
            let Some(target_iqn) = find_kv(kv, "TargetName").filter(|v| !v.is_empty()) else {
                return Some(LoginStatus::MISSING_PARAMETER);
            };
            match self.provider.resolve_target(target_iqn, self.peer_ip) {
                Ok(resolved) => {
                    self.params.target_alias = resolved.target_alias.clone();
                    self.target_iqn = Some(resolved.iqn.clone());
                    self.resolved = Some(resolved);
                }
                Err(TargetAuthError::NotFound) => return Some(LoginStatus::TARGET_NOT_FOUND),
                Err(TargetAuthError::UnauthorizedIp) => {
                    return Some(LoginStatus::AUTHORIZATION_FAILURE);
                }
                Err(TargetAuthError::ChapRequired | TargetAuthError::ChapFailed) => {
                    return Some(LoginStatus::AUTHENTICATION_FAILURE);
                }
            }
        }

        match req.csg {
            LoginStage::SecurityNegotiation => {
                self.stage = LoginStage::SecurityNegotiation;
            }
            LoginStage::LoginOperationalNegotiation => {
                if self.chap_required() {
                    return Some(LoginStatus::AUTHENTICATION_FAILURE);
                }
                self.stage = LoginStage::LoginOperationalNegotiation;
                self.auth_state = AuthState::Authenticated;
            }
            LoginStage::FullFeaturePhase => {
                return Some(LoginStatus::INVALID_DURING_LOGIN);
            }
        }

        self.initialized = true;
        None
    }

    fn chap_required(&self) -> bool {
        if self.config.require_chap {
            return true;
        }
        if let Some(ref res) = self.resolved {
            res.chap_username.is_some() || res.chap_secret.is_some()
        } else {
            false
        }
    }

    fn step_security<F>(
        &mut self,
        req: &LoginReqPdu,
        kv: &[(String, String)],
        alloc_tsih: F,
    ) -> LoginStep
    where
        F: FnOnce() -> u16,
    {
        let mut resp_pairs: Vec<(String, String)> = Vec::new();
        if self.session_type == SessionType::Normal && !self.sent_tpgt {
            self.sent_tpgt = true;
            resp_pairs.push(("TargetPortalGroupTag".to_string(), "1".to_string()));
        }

        if self.auth_state == AuthState::Initial {
            let offered = find_kv(kv, "AuthMethod");
            let chap_req = self.chap_required();
            if let Some(methods) = offered {
                let list: Vec<&str> = methods.split(',').map(str::trim).collect();
                if chap_req {
                    if !list.contains(&"CHAP") {
                        return LoginStep::Failed(
                            self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                        );
                    }
                    if self
                        .resolved
                        .as_ref()
                        .and_then(|r| r.chap_secret.as_ref())
                        .is_none()
                    {
                        return LoginStep::Failed(
                            self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                        );
                    }
                    resp_pairs.push(("AuthMethod".to_string(), "CHAP".to_string()));
                    self.auth_state = AuthState::ChapAlgorithmWait;
                } else {
                    // Pick first supported method in initiator's preference order.
                    let has_secret = self
                        .resolved
                        .as_ref()
                        .and_then(|r| r.chap_secret.as_ref())
                        .is_some();
                    let picked = list
                        .iter()
                        .copied()
                        .find(|m| *m == "None" || (*m == "CHAP" && has_secret));
                    match picked {
                        Some("None") => {
                            resp_pairs.push(("AuthMethod".to_string(), "None".to_string()));
                            self.auth_state = AuthState::Authenticated;
                        }
                        Some("CHAP") => {
                            resp_pairs.push(("AuthMethod".to_string(), "CHAP".to_string()));
                            self.auth_state = AuthState::ChapAlgorithmWait;
                        }
                        _ => {
                            return LoginStep::Failed(
                                self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                            );
                        }
                    }
                }
            } else if !chap_req && req.transit {
                self.auth_state = AuthState::Authenticated;
            } else {
                return LoginStep::Failed(
                    self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                );
            }
        }

        if self.auth_state == AuthState::ChapAlgorithmWait {
            if let Some(algos) = find_kv(kv, "CHAP_A") {
                if !algos.split(',').map(str::trim).any(|a| a == "5") {
                    return LoginStep::Failed(
                        self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                    );
                }
                let mut challenge = [0u8; 16];
                rand::thread_rng().fill_bytes(&mut challenge);
                let chap_id = rand::random::<u8>();
                resp_pairs.push(("CHAP_A".to_string(), "5".to_string()));
                resp_pairs.push(("CHAP_I".to_string(), chap_id.to_string()));
                resp_pairs.push((
                    "CHAP_C".to_string(),
                    format!("0x{}", hex_encode(&challenge)),
                ));
                self.auth_state = AuthState::ChapResponseWait { chap_id, challenge };
                return LoginStep::Continue(self.build_resp(
                    req,
                    false,
                    LoginStage::SecurityNegotiation,
                    LoginStage::SecurityNegotiation,
                    0,
                    LoginStatus::SUCCESS,
                    encode_kv_pairs(&resp_pairs),
                    false,
                ));
            }
            // Wait for next PDU carrying CHAP_A=5
            return LoginStep::Continue(self.build_resp(
                req,
                false,
                LoginStage::SecurityNegotiation,
                LoginStage::SecurityNegotiation,
                0,
                LoginStatus::SUCCESS,
                encode_kv_pairs(&resp_pairs),
                false,
            ));
        }

        if let AuthState::ChapResponseWait { chap_id, challenge } = self.auth_state {
            let Some(chap_n) = find_kv(kv, "CHAP_N") else {
                return LoginStep::Failed(
                    self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                );
            };
            let Some(chap_r) = find_kv(kv, "CHAP_R") else {
                return LoginStep::Failed(
                    self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                );
            };
            if !self.verify_chap(chap_id, &challenge, chap_n, chap_r) {
                return LoginStep::Failed(
                    self.error_resp(req, LoginStatus::AUTHENTICATION_FAILURE),
                );
            }
            self.auth_state = AuthState::Authenticated;
        }

        // Authenticated in SecurityNegotiation stage
        if req.transit {
            match req.nsg {
                LoginStage::LoginOperationalNegotiation => {
                    self.stage = LoginStage::LoginOperationalNegotiation;
                    LoginStep::Continue(self.build_resp(
                        req,
                        true,
                        LoginStage::SecurityNegotiation,
                        LoginStage::LoginOperationalNegotiation,
                        0,
                        LoginStatus::SUCCESS,
                        encode_kv_pairs(&resp_pairs),
                        false,
                    ))
                }
                LoginStage::FullFeaturePhase => {
                    let tsih = alloc_tsih();
                    self.stage = LoginStage::FullFeaturePhase;
                    let resp = self.build_resp(
                        req,
                        true,
                        LoginStage::SecurityNegotiation,
                        LoginStage::FullFeaturePhase,
                        tsih,
                        LoginStatus::SUCCESS,
                        encode_kv_pairs(&resp_pairs),
                        true,
                    );
                    let completed = self.finish_login(tsih, resp.stat_sn);
                    LoginStep::Complete(resp, Box::new(completed))
                }
                LoginStage::SecurityNegotiation => {
                    LoginStep::Failed(self.error_resp(req, LoginStatus::INITIATOR_ERROR))
                }
            }
        } else {
            LoginStep::Continue(self.build_resp(
                req,
                false,
                LoginStage::SecurityNegotiation,
                LoginStage::SecurityNegotiation,
                0,
                LoginStatus::SUCCESS,
                encode_kv_pairs(&resp_pairs),
                false,
            ))
        }
    }

    fn step_operational<F>(
        &mut self,
        req: &LoginReqPdu,
        kv: &[(String, String)],
        alloc_tsih: F,
    ) -> LoginStep
    where
        F: FnOnce() -> u16,
    {
        let is_normal = self.session_type == SessionType::Normal;
        let mut resp_pairs = Vec::new();
        if is_normal && !self.sent_tpgt {
            self.sent_tpgt = true;
            resp_pairs.push(("TargetPortalGroupTag".to_string(), "1".to_string()));
        }

        match negotiate_operational(&mut self.params, self.config, kv, is_normal) {
            Ok(pairs) => resp_pairs.extend(pairs),
            Err(_) => {
                return LoginStep::Failed(self.error_resp(req, LoginStatus::INITIATOR_ERROR));
            }
        }

        if req.transit {
            if req.nsg != LoginStage::FullFeaturePhase {
                return LoginStep::Failed(self.error_resp(req, LoginStatus::INITIATOR_ERROR));
            }
            let tsih = alloc_tsih();
            self.stage = LoginStage::FullFeaturePhase;
            let resp = self.build_resp(
                req,
                true,
                LoginStage::LoginOperationalNegotiation,
                LoginStage::FullFeaturePhase,
                tsih,
                LoginStatus::SUCCESS,
                encode_kv_pairs(&resp_pairs),
                true,
            );
            let completed = self.finish_login(tsih, resp.stat_sn);
            LoginStep::Complete(resp, Box::new(completed))
        } else {
            LoginStep::Continue(self.build_resp(
                req,
                false,
                LoginStage::LoginOperationalNegotiation,
                LoginStage::LoginOperationalNegotiation,
                0,
                LoginStatus::SUCCESS,
                encode_kv_pairs(&resp_pairs),
                false,
            ))
        }
    }

    fn verify_chap(&self, chap_id: u8, challenge: &[u8; 16], chap_n: &str, chap_r: &str) -> bool {
        let Some(ref resolved) = self.resolved else {
            return false;
        };
        if let Some(ref expected_user) = resolved.chap_username {
            if expected_user != chap_n {
                return false;
            }
        }
        let Some(ref secret) = resolved.chap_secret else {
            return false;
        };
        let Some(client_digest) = decode_chap_hex(chap_r) else {
            return false;
        };

        let mut ctx = md5::Context::new();
        ctx.consume([chap_id]);
        ctx.consume(secret.as_bytes());
        ctx.consume(challenge);
        let expected: [u8; 16] = ctx.compute().0;

        // Constant-time compare
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(client_digest.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    #[allow(clippy::too_many_arguments)]
    fn build_resp(
        &mut self,
        req: &LoginReqPdu,
        transit: bool,
        csg: LoginStage,
        nsg: LoginStage,
        tsih: u16,
        status: LoginStatus,
        data: Vec<u8>,
        final_full_feature: bool,
    ) -> LoginRespPdu {
        let stat_sn = self.stat_sn;
        self.stat_sn = self.stat_sn.wrapping_add(1);
        let max_cmd_sn = if final_full_feature {
            self.exp_cmd_sn.wrapping_add(31)
        } else {
            self.exp_cmd_sn
        };
        LoginRespPdu {
            transit,
            cont: false,
            csg,
            nsg,
            version_max: 0,
            version_active: 0,
            isid: req.isid,
            tsih,
            itt: req.itt,
            stat_sn,
            exp_cmd_sn: self.exp_cmd_sn,
            max_cmd_sn,
            status,
            data,
        }
    }

    fn error_resp(&mut self, req: &LoginReqPdu, status: LoginStatus) -> LoginRespPdu {
        self.build_resp(req, false, req.csg, req.csg, 0, status, Vec::new(), false)
    }

    fn finish_login(&mut self, tsih: u16, last_stat_sn: u32) -> CompletedLogin {
        CompletedLogin {
            session_type: self.session_type,
            initiator_name: std::mem::take(&mut self.initiator_name),
            target_iqn: self.target_iqn.take(),
            resolved: self.resolved.take(),
            params: self.params.clone(),
            isid: self.isid,
            tsih,
            cid: self.cid,
            exp_cmd_sn: self.exp_cmd_sn,
            stat_sn: last_stat_sn.wrapping_add(1),
        }
    }
}

fn find_kv<'a>(kv: &'a [(String, String)], key: &str) -> Option<&'a str> {
    kv.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

fn decode_chap_hex(s: &str) -> Option<[u8; 16]> {
    let hex_str = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if hex_str.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, chunk) in hex_str.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_storage::{BlockDevice, StorageError};
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::sync::watch;

    struct DummyDev;
    impl BlockDevice for DummyDev {
        fn logical_block_size(&self) -> u32 {
            512
        }
        fn physical_block_size(&self) -> u32 {
            4096
        }
        fn size(&self) -> u64 {
            1024 * 512
        }
        fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<(), StorageError> {
            Ok(())
        }
        fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<(), StorageError> {
            Ok(())
        }
        fn flush(&self) -> Result<(), StorageError> {
            Ok(())
        }
        fn is_read_only(&self) -> bool {
            false
        }
    }

    struct MockProvider {
        chap: bool,
    }

    impl TargetProvider for MockProvider {
        fn list_targets_for_ip(&self, _peer_ip: Ipv4Addr) -> Vec<String> {
            vec!["iqn.2026-11.id.ictdiskless:client.0001".to_string()]
        }
        fn resolve_target(
            &self,
            target_iqn: &str,
            peer_ip: Ipv4Addr,
        ) -> Result<ResolvedTarget, TargetAuthError> {
            if target_iqn != "iqn.2026-11.id.ictdiskless:client.0001" {
                return Err(TargetAuthError::NotFound);
            }
            if peer_ip != Ipv4Addr::LOCALHOST {
                return Err(TargetAuthError::UnauthorizedIp);
            }
            Ok(ResolvedTarget {
                iqn: target_iqn.to_string(),
                client_id: Some(1),
                target_alias: "PC01".to_string(),
                device: Arc::new(DummyDev),
                chap_username: self.chap.then(|| "user1".to_string()),
                chap_secret: self.chap.then(|| "supersecret123".to_string()),
            })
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
    fn chap_login_full_handshake() {
        let cfg = IscsiConfig::default();
        let provider = MockProvider { chap: true };
        let mut sm = LoginStateMachine::new(&cfg, &provider, Ipv4Addr::LOCALHOST);

        let req1 = LoginReqPdu {
            immediate: true,
            transit: false,
            cont: false,
            csg: LoginStage::SecurityNegotiation,
            nsg: LoginStage::SecurityNegotiation,
            version_max: 0,
            version_min: 0,
            isid: [1, 2, 3, 4, 5, 6],
            tsih: 0,
            itt: 1,
            cid: 0,
            cmd_sn: 10,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", "iqn.test:init"),
                ("SessionType", "Normal"),
                ("TargetName", "iqn.2026-11.id.ictdiskless:client.0001"),
                ("AuthMethod", "CHAP,None"),
            ]),
        };
        let LoginStep::Continue(r1) = sm.handle_request(&req1, || 42) else {
            panic!("expected continue");
        };
        let kv1 = parse_kv_pairs(&r1.data).unwrap();
        assert_eq!(find_kv(&kv1, "AuthMethod"), Some("CHAP"));
        assert_eq!(find_kv(&kv1, "TargetPortalGroupTag"), Some("1"));

        let req2 = LoginReqPdu {
            data: encode_kv_pairs(&[("CHAP_A", "5")]),
            ..req1.clone()
        };
        let LoginStep::Continue(r2) = sm.handle_request(&req2, || 42) else {
            panic!("expected challenge");
        };
        let kv2 = parse_kv_pairs(&r2.data).unwrap();
        let chap_i: u8 = find_kv(&kv2, "CHAP_I").unwrap().parse().unwrap();
        let chap_c = decode_chap_hex(find_kv(&kv2, "CHAP_C").unwrap()).unwrap();

        let mut ctx = md5::Context::new();
        ctx.consume([chap_id_or(chap_i)]);
        ctx.consume(b"supersecret123");
        ctx.consume(chap_c);
        let resp_hash: [u8; 16] = ctx.compute().0;

        let req3 = LoginReqPdu {
            transit: true,
            nsg: LoginStage::LoginOperationalNegotiation,
            data: encode_kv_pairs(&[
                ("CHAP_N", "user1"),
                ("CHAP_R", &format!("0x{}", hex_encode(&resp_hash))),
            ]),
            ..req1.clone()
        };
        let LoginStep::Continue(r3) = sm.handle_request(&req3, || 42) else {
            panic!("expected stage 1 transition");
        };
        assert!(r3.transit);
        assert_eq!(r3.nsg, LoginStage::LoginOperationalNegotiation);

        let req4 = LoginReqPdu {
            transit: true,
            csg: LoginStage::LoginOperationalNegotiation,
            nsg: LoginStage::FullFeaturePhase,
            data: encode_kv_pairs(&[("HeaderDigest", "None"), ("DataDigest", "None")]),
            ..req1
        };
        let LoginStep::Complete(r4, completed) = sm.handle_request(&req4, || 42) else {
            panic!("expected completion");
        };
        assert!(r4.transit);
        assert_eq!(r4.tsih, 42);
        assert_eq!(completed.tsih, 42);
        assert_eq!(completed.exp_cmd_sn, 10);
    }

    fn chap_id_or(v: u8) -> u8 {
        v
    }

    #[test]
    fn chap_wrong_secret_fails_with_auth_failure() {
        let cfg = IscsiConfig::default();
        let provider = MockProvider { chap: true };
        let mut sm = LoginStateMachine::new(&cfg, &provider, Ipv4Addr::LOCALHOST);
        let req1 = LoginReqPdu {
            immediate: true,
            transit: false,
            cont: false,
            csg: LoginStage::SecurityNegotiation,
            nsg: LoginStage::SecurityNegotiation,
            version_max: 0,
            version_min: 0,
            isid: [1; 6],
            tsih: 0,
            itt: 1,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", "iqn.test:init"),
                ("SessionType", "Normal"),
                ("TargetName", "iqn.2026-11.id.ictdiskless:client.0001"),
                ("AuthMethod", "CHAP"),
                ("CHAP_A", "5"),
            ]),
        };
        let LoginStep::Continue(_) = sm.handle_request(&req1, || 1) else {
            panic!("expected challenge");
        };
        let req2 = LoginReqPdu {
            transit: true,
            nsg: LoginStage::FullFeaturePhase,
            data: encode_kv_pairs(&[
                ("CHAP_N", "user1"),
                ("CHAP_R", "0x00000000000000000000000000000000"),
            ]),
            ..req1
        };
        let LoginStep::Failed(r2) = sm.handle_request(&req2, || 1) else {
            panic!("expected auth failure");
        };
        assert_eq!(r2.status, LoginStatus::AUTHENTICATION_FAILURE);
    }
}
