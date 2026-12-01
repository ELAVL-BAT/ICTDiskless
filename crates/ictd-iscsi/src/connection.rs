//! Per-connection iSCSI login and Full-Feature PDU loop (§9.7.3).

use crate::discovery::handle_discovery_text;
use crate::login::{CompletedLogin, LoginStateMachine, LoginStep, SessionType};
use crate::opcodes::{
    logout_resp, task_mgmt_fn, task_mgmt_resp, InitiatorOpcode, RejectReason, TAG_RESERVED,
};
use crate::params::encode_kv_pairs;
use crate::pdu::{
    DataInPdu, DataOutPdu, LoginReqPdu, LogoutReqPdu, LogoutRespPdu, NopInPdu, NopOutPdu, PduError,
    R2tPdu, RawPdu, RejectPdu, ScsiCommandPdu, ScsiResponsePdu, TaskMgmtReqPdu, TaskMgmtRespPdu,
    TextReqPdu, TextRespPdu, MAX_DATA_SEGMENT_LEN,
};
use crate::scsi::sense::{status as scsi_status, SenseData};
use crate::scsi::{execute_immediate, preflight_command, rw, ScsiOutcome, ScsiPreflight};
use crate::session::{SessionCleanupGuard, SessionSeq, TsihAllocator};
use crate::TargetProvider;
use ictd_common::IscsiConfig;
use ictd_storage::BlockDevice;
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{debug, info, warn};

const MAX_READ_CHUNK_BYTES: usize = 262_144;
const MAX_PENDING_TEXT_BYTES: usize = 256 * 1024;

/// Cancel-safe buffered PDU reader over an `AsyncRead` stream.
struct PduReader<R> {
    reader: R,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> PduReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            buf: Vec::with_capacity(8192),
        }
    }

    async fn next_pdu(
        &mut self,
        header_digest: bool,
        data_digest: bool,
        max_data_len: usize,
    ) -> Result<RawPdu, PduError> {
        loop {
            match RawPdu::decode_from_slice(&self.buf, header_digest, data_digest, max_data_len) {
                Ok((pdu, consumed)) => {
                    self.buf.drain(..consumed);
                    return Ok(pdu);
                }
                Err(PduError::Truncated { .. }) => {}
                Err(e) => return Err(e),
            }

            let n = self.reader.read_buf(&mut self.buf).await?;
            if n == 0 {
                return Err(PduError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "peer closed TCP connection",
                )));
            }
        }
    }
}

fn extract_ipv4(addr: IpAddr) -> Option<Ipv4Addr> {
    match addr {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(v6) => v6.to_ipv4_mapped(),
    }
}

/// Drives one accepted iSCSI TCP connection from Login through Full-Feature until disconnect.
#[allow(clippy::too_many_arguments)]
pub async fn handle_connection(
    stream: TcpStream,
    peer_addr: SocketAddr,
    bind_ip: Ipv4Addr,
    listen_port: u16,
    config: IscsiConfig,
    provider: Arc<dyn TargetProvider>,
    tsih_alloc: Arc<TsihAllocator>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), PduError> {
    let _ = stream.set_nodelay(true);

    let Some(peer_ip) = extract_ipv4(peer_addr.ip()) else {
        debug!(%peer_addr, "ignoring non-IPv4 iSCSI connection");
        return Ok(());
    };

    let advertise_ip = if !bind_ip.is_unspecified() {
        bind_ip
    } else {
        stream
            .local_addr()
            .ok()
            .and_then(|a| extract_ipv4(a.ip()))
            .unwrap_or(Ipv4Addr::LOCALHOST)
    };

    let (read_half, write_half) = stream.into_split();
    let mut reader = PduReader::new(read_half);
    let mut writer = BufWriter::new(write_half);

    // 1. Login Phase (always without digests)
    let completed = match run_login_phase(
        &mut reader,
        &mut writer,
        peer_ip,
        &config,
        provider.as_ref(),
        tsih_alloc.as_ref(),
        &mut shutdown,
    )
    .await?
    {
        Some(c) => c,
        None => return Ok(()),
    };

    let is_normal = completed.session_type == SessionType::Normal;
    let tsih = completed.tsih;
    let _guard = SessionCleanupGuard::new(Arc::clone(&provider), tsih_alloc, tsih, is_normal);

    let mut session_cancel = if is_normal {
        let target_iqn = completed.target_iqn.as_deref().unwrap_or("");
        Some(provider.on_session_login(target_iqn, &completed.initiator_name, peer_addr, tsih))
    } else {
        None
    };

    info!(
        %peer_addr,
        tsih,
        initiator = %completed.initiator_name,
        target = ?completed.target_iqn,
        session_type = ?completed.session_type,
        hdr_digest = ?completed.params.header_digest,
        data_digest = ?completed.params.data_digest,
        "iSCSI session entered Full-Feature phase"
    );

    // 2. Full-Feature Phase
    run_full_feature(
        &mut reader,
        &mut writer,
        peer_ip,
        advertise_ip,
        listen_port,
        &config,
        provider.as_ref(),
        completed,
        &mut shutdown,
        session_cancel.as_mut(),
    )
    .await
}

async fn run_login_phase<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut PduReader<R>,
    writer: &mut W,
    peer_ip: Ipv4Addr,
    config: &IscsiConfig,
    provider: &dyn TargetProvider,
    tsih_alloc: &TsihAllocator,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<Option<CompletedLogin>, PduError> {
    info!(%peer_ip, "iSCSI TCP connection accepted, starting Login phase");
    let mut sm = LoginStateMachine::new(config, provider, peer_ip);
    let login_timeout = Duration::from_secs(config.session_timeout_secs.max(10));
    let deadline = Instant::now() + login_timeout;

    loop {
        let raw = tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    return Ok(None);
                }
                continue;
            }
            _ = tokio::time::sleep_until(deadline) => {
                warn!(%peer_ip, "iSCSI login timed out");
                return Ok(None);
            }
            res = reader.next_pdu(false, false, MAX_DATA_SEGMENT_LEN) => {
                match res {
                    Ok(p) => p,
                    Err(PduError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        warn!(%peer_ip, "iSCSI peer closed connection during Login phase (EOF)");
                        return Ok(None);
                    }
                    Err(e) => {
                        warn!(%peer_ip, error = %e, "iSCSI Login PDU read failed");
                        return Err(e);
                    }
                }
            }
        };

        if raw.opcode_raw() != InitiatorOpcode::LoginRequest as u8 {
            warn!(%peer_ip, opcode = raw.opcode_raw(), "unexpected iSCSI opcode during Login phase");
            return Ok(None);
        }
        let req = LoginReqPdu::from_raw(&raw)?;
        info!(
            %peer_ip,
            csg = ?req.csg,
            nsg = ?req.nsg,
            transit = req.transit,
            cont = req.cont,
            tsih = req.tsih,
            cmd_sn = req.cmd_sn,
            data = %String::from_utf8_lossy(&req.data).replace('\0', " "),
            "iSCSI LoginReq received"
        );
        match sm.handle_request(&req, || tsih_alloc.alloc()) {
            LoginStep::Continue(resp) => {
                info!(
                    %peer_ip,
                    csg = ?resp.csg,
                    nsg = ?resp.nsg,
                    transit = resp.transit,
                    tsih = resp.tsih,
                    stat_sn = resp.stat_sn,
                    data = %String::from_utf8_lossy(&resp.data).replace('\0', " "),
                    "iSCSI LoginResp Continue"
                );
                resp.to_raw()?.write_to(writer, false, false).await?;
            }
            LoginStep::Failed(resp) => {
                warn!(
                    %peer_ip,
                    csg = ?resp.csg,
                    status_class = resp.status.class,
                    status_detail = resp.status.detail,
                    "iSCSI LoginResp Failed"
                );
                let _ = resp.to_raw()?.write_to(writer, false, false).await;
                return Ok(None);
            }
            LoginStep::Complete(resp, completed) => {
                info!(
                    %peer_ip,
                    csg = ?resp.csg,
                    nsg = ?resp.nsg,
                    transit = resp.transit,
                    tsih = resp.tsih,
                    stat_sn = resp.stat_sn,
                    data = %String::from_utf8_lossy(&resp.data).replace('\0', " "),
                    "iSCSI LoginResp Complete"
                );
                resp.to_raw()?.write_to(writer, false, false).await?;
                return Ok(Some(*completed));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_full_feature<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut PduReader<R>,
    writer: &mut W,
    peer_ip: Ipv4Addr,
    advertise_ip: Ipv4Addr,
    listen_port: u16,
    config: &IscsiConfig,
    provider: &dyn TargetProvider,
    completed: CompletedLogin,
    shutdown: &mut watch::Receiver<bool>,
    mut session_cancel: Option<&mut watch::Receiver<bool>>,
) -> Result<(), PduError> {
    let hdr_digest = completed.params.header_digest.is_crc32c();
    let data_digest = completed.params.data_digest.is_crc32c();
    let max_rx_len = (completed.params.max_recv_data_segment_length_target as usize).max(512);
    let max_tx_len = (completed.params.max_recv_data_segment_length_initiator as usize)
        .clamp(512, MAX_READ_CHUNK_BYTES);

    let mut seq = SessionSeq::new(completed.exp_cmd_sn, completed.stat_sn);
    let nop_interval = if config.nop_interval_secs > 0 {
        Some(Duration::from_secs(config.nop_interval_secs))
    } else {
        None
    };
    let session_timeout = if config.session_timeout_secs > 0 {
        Some(Duration::from_secs(config.session_timeout_secs))
    } else {
        None
    };

    let mut last_rx = Instant::now();
    let mut next_ping_at = nop_interval.map(|d| Instant::now() + d);
    let mut pending_ping_ttt: Option<u32> = None;
    let mut pending_text: Option<(u32, Vec<u8>)> = None;
    let mut pending_pdus: VecDeque<RawPdu> = VecDeque::new();
    let mut cmd_count: u64 = 0;
    let mut read_count: u64 = 0;
    let mut read_bytes: u64 = 0;

    loop {
        if let Some(ref cancel_rx) = session_cancel {
            if *cancel_rx.borrow() {
                info!(
                    tsih = completed.tsih,
                    "iSCSI session cancelled (reinstatement)"
                );
                return Ok(());
            }
        }

        let raw = if let Some(queued) = pending_pdus.pop_front() {
            queued
        } else {
            let timeout_deadline = session_timeout.map(|d| last_rx + d);

            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return Ok(());
                    }
                    continue;
                }
                _ = wait_cancel(session_cancel.as_deref_mut()) => {
                    info!(tsih = completed.tsih, "iSCSI session cancelled (reinstatement)");
                    return Ok(());
                }
                _ = sleep_opt(timeout_deadline) => {
                    warn!(tsih = completed.tsih, %peer_ip, "iSCSI session timed out");
                    return Ok(());
                }
                _ = sleep_opt(next_ping_at) => {
                    if let Some(interval) = nop_interval {
                        next_ping_at = Some(Instant::now() + interval);
                    }
                    if pending_ping_ttt.is_none() {
                        let ttt = seq.alloc_ttt();
                        pending_ping_ttt = Some(ttt);
                        info!(tsih = completed.tsih, ttt, "sending iSCSI NOP-In ping");
                        let ping = NopInPdu {
                            lun: 0,
                            itt: TAG_RESERVED,
                            ttt,
                            stat_sn: seq.stat_sn,
                            exp_cmd_sn: seq.exp_cmd_sn,
                            max_cmd_sn: seq.max_cmd_sn(),
                            data: Vec::new(),
                        };
                        ping.to_raw()?.write_to(writer, hdr_digest, data_digest).await?;
                    }
                    continue;
                }
                res = reader.next_pdu(hdr_digest, data_digest, max_rx_len) => {
                    match res {
                        Ok(p) => p,
                        Err(PduError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                            info!(tsih = completed.tsih, cmd_count, read_count, read_bytes, "iSCSI peer closed connection (EOF)");
                            return Ok(());
                        }
                        Err(PduError::HeaderDigestMismatch | PduError::DataDigestMismatch) => {
                            return Err(PduError::HeaderDigestMismatch);
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        };

        last_rx = Instant::now();

        let Some(opcode) = InitiatorOpcode::from_byte(raw.opcode_raw()) else {
            send_reject(
                writer,
                &mut seq,
                RejectReason::CommandNotSupported,
                &raw.bhs,
                hdr_digest,
                data_digest,
            )
            .await?;
            continue;
        };

        match opcode {
            InitiatorOpcode::NopOut => {
                let nop = NopOutPdu::from_raw(&raw)?;
                if nop.itt == TAG_RESERVED {
                    // Response to our NOP-In ping
                    info!(
                        tsih = completed.tsih,
                        ttt = nop.ttt,
                        "received iSCSI NOP-Out ping reply"
                    );
                    if pending_ping_ttt == Some(nop.ttt) {
                        pending_ping_ttt = None;
                    }
                } else {
                    info!(
                        tsih = completed.tsih,
                        itt = nop.itt,
                        data_len = nop.data.len(),
                        "received initiator iSCSI NOP-Out ping"
                    );
                    seq.on_cmd_sn(nop.cmd_sn, nop.immediate);
                    let mut echo_data = nop.data;
                    echo_data.truncate(max_tx_len);
                    let echo = NopInPdu {
                        lun: nop.lun,
                        itt: nop.itt,
                        ttt: TAG_RESERVED,
                        stat_sn: seq.next_stat_sn(),
                        exp_cmd_sn: seq.exp_cmd_sn,
                        max_cmd_sn: seq.max_cmd_sn(),
                        data: echo_data,
                    };
                    echo.to_raw()?
                        .write_to(writer, hdr_digest, data_digest)
                        .await?;
                }
            }

            InitiatorOpcode::TextRequest => {
                let req = TextReqPdu::from_raw(&raw)?;
                info!(
                    tsih = completed.tsih,
                    itt = req.itt,
                    cont = req.cont,
                    "received iSCSI TextRequest"
                );
                seq.on_cmd_sn(req.cmd_sn, req.immediate);

                let (_, buf) = pending_text.get_or_insert_with(|| (req.itt, Vec::new()));
                if buf.len() + req.data.len() > MAX_PENDING_TEXT_BYTES {
                    pending_text = None;
                    send_reject(
                        writer,
                        &mut seq,
                        RejectReason::ProtocolError,
                        &raw.bhs,
                        hdr_digest,
                        data_digest,
                    )
                    .await?;
                    continue;
                }
                buf.extend_from_slice(&req.data);

                if req.cont {
                    let resp = TextRespPdu {
                        final_bit: false,
                        cont: false,
                        lun: req.lun,
                        itt: req.itt,
                        ttt: TAG_RESERVED,
                        stat_sn: seq.next_stat_sn(),
                        exp_cmd_sn: seq.exp_cmd_sn,
                        max_cmd_sn: seq.max_cmd_sn(),
                        data: Vec::new(),
                    };
                    resp.to_raw()?
                        .write_to(writer, hdr_digest, data_digest)
                        .await?;
                    continue;
                }

                let (_, full_data) = pending_text.take().unwrap_or((req.itt, Vec::new()));
                let resp_data = if completed.session_type == SessionType::Discovery {
                    match handle_discovery_text(
                        &full_data,
                        peer_ip,
                        advertise_ip,
                        listen_port,
                        provider,
                    ) {
                        Ok(bytes) => bytes,
                        Err(reason) => {
                            send_reject(
                                writer,
                                &mut seq,
                                reason,
                                &raw.bhs,
                                hdr_digest,
                                data_digest,
                            )
                            .await?;
                            continue;
                        }
                    }
                } else {
                    // Normal session text request: respond NotUnderstood for any keys
                    match crate::params::parse_kv_pairs(&full_data) {
                        Ok(pairs) => {
                            let unknown: Vec<(String, String)> = pairs
                                .into_iter()
                                .map(|(k, _)| (k, "NotUnderstood".to_string()))
                                .collect();
                            encode_kv_pairs(&unknown)
                        }
                        Err(_) => {
                            send_reject(
                                writer,
                                &mut seq,
                                RejectReason::InvalidPduField,
                                &raw.bhs,
                                hdr_digest,
                                data_digest,
                            )
                            .await?;
                            continue;
                        }
                    }
                };

                let resp = TextRespPdu {
                    final_bit: true,
                    cont: false,
                    lun: req.lun,
                    itt: req.itt,
                    ttt: TAG_RESERVED,
                    stat_sn: seq.next_stat_sn(),
                    exp_cmd_sn: seq.exp_cmd_sn,
                    max_cmd_sn: seq.max_cmd_sn(),
                    data: resp_data,
                };
                resp.to_raw()?
                    .write_to(writer, hdr_digest, data_digest)
                    .await?;
            }

            InitiatorOpcode::LogoutRequest => {
                let req = LogoutReqPdu::from_raw(&raw)?;
                info!(
                    tsih = completed.tsih,
                    reason_code = req.reason_code,
                    "received iSCSI LogoutRequest"
                );
                seq.on_cmd_sn(req.cmd_sn, req.immediate);
                let resp = LogoutRespPdu {
                    response: logout_resp::SUCCESS,
                    itt: req.itt,
                    stat_sn: seq.next_stat_sn(),
                    exp_cmd_sn: seq.exp_cmd_sn,
                    max_cmd_sn: seq.max_cmd_sn(),
                    time2wait: completed.params.default_time2wait.min(u32::from(u16::MAX)) as u16,
                    time2retain: completed
                        .params
                        .default_time2retain
                        .min(u32::from(u16::MAX)) as u16,
                };
                resp.to_raw()?
                    .write_to(writer, hdr_digest, data_digest)
                    .await?;
                return Ok(());
            }

            InitiatorOpcode::ScsiTaskMgmt => {
                let req = TaskMgmtReqPdu::from_raw(&raw)?;
                info!(
                    tsih = completed.tsih,
                    function = req.function,
                    itt = req.itt,
                    ref_tag = req.referenced_task_tag,
                    "received iSCSI ScsiTaskMgmt"
                );
                seq.on_cmd_sn(req.cmd_sn, req.immediate);
                let code = match req.function {
                    task_mgmt_fn::ABORT_TASK
                    | task_mgmt_fn::LOGICAL_UNIT_RESET
                    | task_mgmt_fn::TARGET_WARM_RESET => task_mgmt_resp::FUNCTION_COMPLETE,
                    _ => task_mgmt_resp::FUNCTION_NOT_SUPPORTED,
                };
                let resp = TaskMgmtRespPdu {
                    response: code,
                    itt: req.itt,
                    stat_sn: seq.next_stat_sn(),
                    exp_cmd_sn: seq.exp_cmd_sn,
                    max_cmd_sn: seq.max_cmd_sn(),
                };
                resp.to_raw()?
                    .write_to(writer, hdr_digest, data_digest)
                    .await?;
            }

            InitiatorOpcode::ScsiCommand => {
                if completed.session_type != SessionType::Normal {
                    send_reject(
                        writer,
                        &mut seq,
                        RejectReason::ProtocolError,
                        &raw.bhs,
                        hdr_digest,
                        data_digest,
                    )
                    .await?;
                    continue;
                }
                let Some(ref resolved) = completed.resolved else {
                    return Ok(());
                };
                let cmd = ScsiCommandPdu::from_raw(&raw)?;
                seq.on_cmd_sn(cmd.cmd_sn, cmd.immediate);
                cmd_count += 1;
                let op = cmd.cdb[0];
                let is_read = op == 0x28 || op == 0x88;
                if is_read {
                    read_count += 1;
                    read_bytes += u64::from(cmd.expected_data_transfer_length);
                }
                if cmd_count <= 40 || !is_read || read_count.is_multiple_of(500) {
                    info!(
                        tsih = completed.tsih,
                        cmd_count,
                        cmd_sn = cmd.cmd_sn,
                        itt = cmd.itt,
                        lun = cmd.lun,
                        op = format!("0x{op:02X}"),
                        edtl = cmd.expected_data_transfer_length,
                        imm_len = cmd.data.len(),
                        f = cmd.final_bit,
                        read_count,
                        read_bytes,
                        "SCSI command"
                    );
                }

                handle_scsi_command(
                    reader,
                    writer,
                    &mut seq,
                    &cmd,
                    &completed,
                    resolved.device.clone(),
                    resolved.client_id,
                    provider,
                    hdr_digest,
                    data_digest,
                    max_rx_len,
                    max_tx_len,
                    shutdown,
                    session_cancel.as_deref_mut(),
                    &mut last_rx,
                    session_timeout,
                    &mut pending_pdus,
                )
                .await?;
            }

            InitiatorOpcode::SnackRequest => {
                let _ = crate::pdu::SnackReqPdu::from_raw(&raw)?;
                send_reject(
                    writer,
                    &mut seq,
                    RejectReason::SnackReject,
                    &raw.bhs,
                    hdr_digest,
                    data_digest,
                )
                .await?;
            }

            InitiatorOpcode::ScsiDataOut | InitiatorOpcode::LoginRequest => {
                send_reject(
                    writer,
                    &mut seq,
                    RejectReason::ProtocolError,
                    &raw.bhs,
                    hdr_digest,
                    data_digest,
                )
                .await?;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_scsi_command<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut PduReader<R>,
    writer: &mut W,
    seq: &mut SessionSeq,
    cmd: &ScsiCommandPdu,
    completed: &CompletedLogin,
    device: Arc<dyn BlockDevice>,
    client_id: Option<i64>,
    provider: &dyn TargetProvider,
    hdr_digest: bool,
    data_digest: bool,
    max_rx_len: usize,
    max_tx_len: usize,
    shutdown: &mut watch::Receiver<bool>,
    mut session_cancel: Option<&mut watch::Receiver<bool>>,
    last_rx: &mut Instant,
    session_timeout: Option<Duration>,
    pending_pdus: &mut VecDeque<RawPdu>,
) -> Result<(), PduError> {
    let op = cmd.cdb[0];
    let preflight = match preflight_command(device.as_ref(), cmd.lun, &cmd.cdb) {
        Ok(p) => p,
        Err(sense) => {
            info!(
                tsih = completed.tsih,
                itt = cmd.itt,
                op = format!("0x{op:02X}"),
                key = sense.key,
                asc = sense.asc,
                ascq = sense.ascq,
                "SCSI preflight CHECK CONDITION"
            );
            return send_check_condition(writer, seq, cmd.itt, &sense, hdr_digest, data_digest)
                .await;
        }
    };

    match preflight {
        ScsiPreflight::Immediate(parsed_cdb) => {
            let target_iqn = completed.target_iqn.as_deref().unwrap_or("");
            let (outcome, bytes_read) = execute_immediate(
                device,
                cmd.lun,
                parsed_cdb,
                target_iqn,
                client_id,
                completed.tsih,
                completed.params.max_burst_length,
            )
            .await;

            if bytes_read > 0 {
                provider.on_session_io(completed.tsih, bytes_read, 0);
            }

            match outcome {
                ScsiOutcome::GoodData(data) => {
                    send_scsi_data_in_or_good(
                        writer,
                        seq,
                        cmd,
                        &data,
                        max_tx_len,
                        hdr_digest,
                        data_digest,
                    )
                    .await
                }
                ScsiOutcome::CheckCondition(sense) => {
                    info!(
                        tsih = completed.tsih,
                        itt = cmd.itt,
                        op = format!("0x{op:02X}"),
                        key = sense.key,
                        asc = sense.asc,
                        ascq = sense.ascq,
                        "SCSI CHECK CONDITION"
                    );
                    send_check_condition(writer, seq, cmd.itt, &sense, hdr_digest, data_digest)
                        .await
                }
            }
        }

        ScsiPreflight::NeedsWriteData {
            offset,
            byte_len,
            fua,
            ignore_payload,
        } => {
            if !cmd.data.is_empty()
                && (!completed.params.immediate_data
                    || cmd.data.len() > byte_len
                    || cmd.data.len() > completed.params.first_burst_length as usize)
            {
                let sense = SenseData::invalid_field_in_cdb();
                info!(
                    tsih = completed.tsih,
                    itt = cmd.itt,
                    op = format!("0x{op:02X}"),
                    imm_len = cmd.data.len(),
                    byte_len,
                    "SCSI invalid immediate write payload"
                );
                return send_check_condition(writer, seq, cmd.itt, &sense, hdr_digest, data_digest)
                    .await;
            }

            let mut write_buf = vec![0u8; byte_len];
            let mut received = cmd.data.len();
            if received > 0 {
                write_buf[..received].copy_from_slice(&cmd.data);
            }

            let mut r2t_sn = 0u32;
            let max_burst = completed.params.max_burst_length.max(512) as usize;
            if received < byte_len {
                info!(
                    tsih = completed.tsih,
                    itt = cmd.itt,
                    byte_len,
                    imm_len = received,
                    max_burst,
                    "iSCSI sending R2T for Write"
                );
            }

            while received < byte_len {
                let burst_len = (byte_len - received).min(max_burst);
                let ttt = seq.alloc_ttt();
                let r2t = R2tPdu {
                    lun: cmd.lun,
                    itt: cmd.itt,
                    ttt,
                    stat_sn: seq.stat_sn,
                    exp_cmd_sn: seq.exp_cmd_sn,
                    max_cmd_sn: seq.max_cmd_sn(),
                    r2t_sn,
                    buffer_offset: received as u32,
                    desired_data_transfer_length: burst_len as u32,
                };
                r2t_sn = r2t_sn.wrapping_add(1);
                r2t.to_raw()?
                    .write_to(writer, hdr_digest, data_digest)
                    .await?;

                let burst_end = received + burst_len;
                let mut expected_data_sn = 0u32;

                while received < burst_end {
                    let timeout_deadline = session_timeout.map(|d| *last_rx + d);
                    let raw = tokio::select! {
                        _ = shutdown.changed() => {
                            if *shutdown.borrow() {
                                return Err(PduError::Io(io::Error::new(
                                    io::ErrorKind::ConnectionAborted,
                                    "shutdown",
                                )));
                            }
                            continue;
                        }
                        _ = wait_cancel(session_cancel.as_deref_mut()) => {
                            return Err(PduError::Io(io::Error::new(
                                io::ErrorKind::ConnectionAborted,
                                "session reinstated",
                            )));
                        }
                        _ = sleep_opt(timeout_deadline) => {
                            return Err(PduError::Io(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "timed out waiting for Data-Out",
                            )));
                        }
                        res = reader.next_pdu(hdr_digest, data_digest, max_rx_len) => res?,
                    };

                    *last_rx = Instant::now();

                    match InitiatorOpcode::from_byte(raw.opcode_raw()) {
                        Some(InitiatorOpcode::NopOut) => {
                            let nop = NopOutPdu::from_raw(&raw)?;
                            if nop.itt != TAG_RESERVED {
                                seq.on_cmd_sn(nop.cmd_sn, nop.immediate);
                                let mut echo_data = nop.data;
                                echo_data.truncate(max_tx_len);
                                let echo = NopInPdu {
                                    lun: nop.lun,
                                    itt: nop.itt,
                                    ttt: TAG_RESERVED,
                                    stat_sn: seq.next_stat_sn(),
                                    exp_cmd_sn: seq.exp_cmd_sn,
                                    max_cmd_sn: seq.max_cmd_sn(),
                                    data: echo_data,
                                };
                                echo.to_raw()?
                                    .write_to(writer, hdr_digest, data_digest)
                                    .await?;
                            }
                        }
                        Some(InitiatorOpcode::ScsiDataOut) => {
                            let dout = DataOutPdu::from_raw(&raw)?;
                            if dout.itt != cmd.itt
                                || dout.ttt != ttt
                                || dout.data_sn != expected_data_sn
                                || dout.buffer_offset as usize != received
                                || received + dout.data.len() > burst_end
                            {
                                send_reject(
                                    writer,
                                    seq,
                                    RejectReason::ProtocolError,
                                    &raw.bhs,
                                    hdr_digest,
                                    data_digest,
                                )
                                .await?;
                                return Err(PduError::Io(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "invalid Data-Out sequence or offset",
                                )));
                            }
                            let next = received + dout.data.len();
                            write_buf[received..next].copy_from_slice(&dout.data);
                            received = next;
                            expected_data_sn = expected_data_sn.wrapping_add(1);
                            if dout.final_bit {
                                break;
                            }
                        }
                        Some(
                            InitiatorOpcode::ScsiCommand
                            | InitiatorOpcode::ScsiTaskMgmt
                            | InitiatorOpcode::TextRequest
                            | InitiatorOpcode::LogoutRequest,
                        ) if pending_pdus.len() < 64 => {
                            info!(
                                tsih = completed.tsih,
                                opcode = raw.opcode_raw(),
                                pending = pending_pdus.len() + 1,
                                "queued pipelined PDU arriving during R2T Data-Out"
                            );
                            pending_pdus.push_back(raw);
                        }
                        _ => {
                            warn!(
                                tsih = completed.tsih,
                                opcode = raw.opcode_raw(),
                                "unexpected PDU during R2T Data-Out, sending Reject"
                            );
                            send_reject(
                                writer,
                                seq,
                                RejectReason::ProtocolError,
                                &raw.bhs,
                                hdr_digest,
                                data_digest,
                            )
                            .await?;
                            return Err(PduError::Io(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "unexpected PDU during R2T Data-Out",
                            )));
                        }
                    }
                }
            }

            if ignore_payload {
                return send_scsi_good(
                    writer,
                    seq,
                    cmd.itt,
                    0,
                    false,
                    false,
                    hdr_digest,
                    data_digest,
                )
                .await;
            }

            match rw::exec_write(device, offset, write_buf, fua).await {
                Ok(()) => {
                    info!(
                        tsih = completed.tsih,
                        itt = cmd.itt,
                        byte_len,
                        offset,
                        "iSCSI Write Data-Out completed"
                    );
                    provider.on_session_io(completed.tsih, 0, byte_len as u64);
                    send_scsi_good(
                        writer,
                        seq,
                        cmd.itt,
                        0,
                        false,
                        false,
                        hdr_digest,
                        data_digest,
                    )
                    .await
                }
                Err(sense) => {
                    info!(
                        tsih = completed.tsih,
                        itt = cmd.itt,
                        op = format!("0x{op:02X}"),
                        key = sense.key,
                        asc = sense.asc,
                        ascq = sense.ascq,
                        "SCSI write CHECK CONDITION"
                    );
                    send_check_condition(writer, seq, cmd.itt, &sense, hdr_digest, data_digest)
                        .await
                }
            }
        }
    }
}

async fn send_scsi_data_in_or_good<W: AsyncWrite + Unpin>(
    writer: &mut W,
    seq: &mut SessionSeq,
    cmd: &ScsiCommandPdu,
    data: &[u8],
    max_tx_len: usize,
    hdr_digest: bool,
    data_digest: bool,
) -> Result<(), PduError> {
    let edtl = cmd.expected_data_transfer_length as usize;
    let actual = data.len();

    if actual == 0 || edtl == 0 {
        let overflow = actual > edtl;
        let underflow = actual < edtl;
        let residual = actual.abs_diff(edtl) as u32;
        return send_scsi_good(
            writer,
            seq,
            cmd.itt,
            residual,
            overflow,
            underflow,
            hdr_digest,
            data_digest,
        )
        .await;
    }

    let send_len = actual.min(edtl);
    let overflow = actual > edtl;
    let underflow = actual < edtl;
    let residual = actual.abs_diff(edtl) as u32;

    let payload = &data[..send_len];
    let total_chunks = send_len.div_ceil(max_tx_len);
    let mut offset = 0usize;

    for (idx, chunk) in payload.chunks(max_tx_len).enumerate() {
        let is_last = idx + 1 == total_chunks;
        let stat_sn = if is_last { seq.next_stat_sn() } else { 0 };
        let data_in = DataInPdu {
            final_bit: is_last,
            acknowledge: false,
            overflow: is_last && overflow,
            underflow: is_last && underflow,
            status_valid: is_last,
            status: if is_last { scsi_status::GOOD } else { 0 },
            lun: 0,
            itt: cmd.itt,
            ttt: TAG_RESERVED,
            stat_sn,
            exp_cmd_sn: seq.exp_cmd_sn,
            max_cmd_sn: seq.max_cmd_sn(),
            data_sn: idx as u32,
            buffer_offset: offset as u32,
            residual_count: if is_last { residual } else { 0 },
            data: chunk.to_vec(),
        };
        data_in
            .to_raw()?
            .write_unflushed(writer, hdr_digest, data_digest)
            .await?;
        offset += chunk.len();
    }
    writer.flush().await?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn send_scsi_good<W: AsyncWrite + Unpin>(
    writer: &mut W,
    seq: &mut SessionSeq,
    itt: u32,
    residual_count: u32,
    overflow: bool,
    underflow: bool,
    hdr_digest: bool,
    data_digest: bool,
) -> Result<(), PduError> {
    let resp = ScsiResponsePdu {
        overflow,
        underflow,
        response: 0x00,
        status: scsi_status::GOOD,
        itt,
        stat_sn: seq.next_stat_sn(),
        exp_cmd_sn: seq.exp_cmd_sn,
        max_cmd_sn: seq.max_cmd_sn(),
        exp_data_sn: 0,
        residual_count,
        data: Vec::new(),
    };
    resp.to_raw()?
        .write_to(writer, hdr_digest, data_digest)
        .await
}

async fn send_check_condition<W: AsyncWrite + Unpin>(
    writer: &mut W,
    seq: &mut SessionSeq,
    itt: u32,
    sense: &SenseData,
    hdr_digest: bool,
    data_digest: bool,
) -> Result<(), PduError> {
    let resp = ScsiResponsePdu {
        overflow: false,
        underflow: false,
        response: 0x00,
        status: scsi_status::CHECK_CONDITION,
        itt,
        stat_sn: seq.next_stat_sn(),
        exp_cmd_sn: seq.exp_cmd_sn,
        max_cmd_sn: seq.max_cmd_sn(),
        exp_data_sn: 0,
        residual_count: 0,
        data: sense.to_iscsi_autosense(),
    };
    resp.to_raw()?
        .write_to(writer, hdr_digest, data_digest)
        .await
}

async fn send_reject<W: AsyncWrite + Unpin>(
    writer: &mut W,
    seq: &mut SessionSeq,
    reason: RejectReason,
    offending_bhs: &[u8; 48],
    hdr_digest: bool,
    data_digest: bool,
) -> Result<(), PduError> {
    warn!(
        stat_sn = seq.stat_sn,
        ?reason,
        opcode = offending_bhs[0],
        "sending iSCSI Reject PDU"
    );
    let rej = RejectPdu {
        reason: reason as u8,
        stat_sn: seq.next_stat_sn(),
        exp_cmd_sn: seq.exp_cmd_sn,
        max_cmd_sn: seq.max_cmd_sn(),
        data_sn_or_r2t_sn: 0,
        data: offending_bhs.to_vec(),
    };
    rej.to_raw()?
        .write_to(writer, hdr_digest, data_digest)
        .await
}

async fn wait_cancel(cancel: Option<&mut watch::Receiver<bool>>) {
    match cancel {
        Some(rx) => {
            let _ = rx.changed().await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn sleep_opt(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending::<()>().await,
    }
}
