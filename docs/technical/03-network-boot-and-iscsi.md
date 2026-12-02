# Technical Reference — Network Boot & iSCSI Target (`ictd-net`, `ictd-dhcp`, `ictd-tftp`, `ictd-boot`, `tools/ipxe`, `ictd-iscsi`)

---

## 1. Crate: `ictd-net`

**Path:** `crates/ictd-net/` (`#![forbid(unsafe_code)]`)  
**Dependencies:** `thiserror`, `tokio`, `socket2`, `ictd-common`, `ictd-winapi`.

- **`src/error.rs`:** `NetError::{AdapterEnum(WinApiError), Bind { addr, source, hint }, SocketConfig { addr, source }}`.
- **`src/interfaces.rs`:**
  - `NetworkInterface`: `if_index`, `adapter_name`, `friendly_name`, `description`, `ip`, `prefix_len`, `subnet_mask`, `mac`, `link_speed_bps`, `dhcp_enabled`, `is_up`.
  - `is_apipa()`: checks `169.254.0.0/16`; `is_windows_ics()`: checks `192.168.137.1`.
  - `format_speed(bps)`: handles `u64::MAX` or `0` from `GetAdaptersAddresses` on virtual/down adapters cleanly without overflowing; formats `Gbps`/`Mbps`/`kbps`.
  - `pick_default_lab_adapter(interfaces)`: excludes `!is_up`, APIPA, and Windows ICS (`192.168.137.1`); ranks by `(ethernet_bonus: Ethernet=2 / other=1 / Wi-Fi=0, static_bonus, speed)`.
- **`src/udp.rs`:**
  - `port_conflict_hint(port, err)`: actionable hints for `AddrInUse`/`PermissionDenied` on `67` (`SharedAccess` / DHCP Server / elevation), `69` (TFTP/WDS), `4011` (WDS BINL), `8080`, `3260` (Microsoft iSCSI Target).
  - `bind_udp_unicast(ip, port)`: non-blocking IPv4 UDP socket bound to `(ip, port)`.
  - `bind_dhcp_socket(ip, port)`: sets `SO_REUSEADDR = true`, `SO_BROADCAST = true`, `nonblocking = true`, and binds specifically to `(bind_ip, port)` rather than `0.0.0.0` so Windows `SharedAccess` (`192.168.137.1:67`) can coexist.

---

## 2. Crate: `ictd-dhcp`

**Path:** `crates/ictd-dhcp/` (`#![forbid(unsafe_code)]`)  
**Specs:** RFC 2131 (DHCP), RFC 2132 (Options), RFC 4578 (PXE Arch).

### Wire Codec (`packet.rs` & `options.rs`)
- **BOOTP/DHCP frame (`packet.rs`):** 236-byte header (`op`, `htype`, `hlen`, `hops`, `xid`, `secs`, `flags`, `ciaddr`, `yiaddr`, `siaddr`, `giaddr`, `chaddr[16]`, `sname[64]`, `file[128]`), 4-byte magic cookie `[99, 130, 83, 99]`, TLVs padded to `MIN_DHCP_PACKET_LEN = 300`. `set_file_str` copies up to 127 bytes into zeroed `file`.
- **Options (`options.rs`):** `OPT_PAD=0`, `OPT_SUBNET_MASK=1`, `OPT_ROUTER=3`, `OPT_DNS=6`, `OPT_HOSTNAME=12`, `OPT_DOMAIN_NAME=15`, `OPT_VENDOR_SPECIFIC=43`, `OPT_REQUESTED_IP=50`, `OPT_LEASE_TIME=51`, `OPT_OVERLOAD=52`, `OPT_MESSAGE_TYPE=53`, `OPT_SERVER_ID=54`, `OPT_PARAM_REQUEST_LIST=55`, `OPT_MAX_MESSAGE_SIZE=57`, `OPT_RENEWAL_TIME=58`, `OPT_REBINDING_TIME=59`, `OPT_VENDOR_CLASS_ID=60`, `OPT_CLIENT_ID=61`, `OPT_TFTP_SERVER_NAME=66`, `OPT_BOOTFILE_NAME=67`, `OPT_USER_CLASS=77`, `OPT_CLIENT_ARCH=93`, `OPT_CLIENT_NDI=94`, `OPT_CLIENT_UUID=97`, `OPT_IPXE_ENCAP=175`, `OPT_END=255`.
- `build_pxe_vendor_option43()`: `vec![6, 1, 0x08, 0xFF]` (`PXE_DISCOVERY_CONTROL = 0x08`, use bootfile without multicast/broadcast discovery).

### Client Classification (`pxe.rs`)
- `ClientArch`: `0x0000 -> Bios`, `0x0006 -> EfiIa32`, `0x0007 | 0x0009 -> EfiX64`, `0x0010 -> EfiX64Http`, `Other(u16)`.
- `classify(pkt)`:
  - `is_pxe`: Option 60 starts with `"PXEClient"`.
  - `is_ipxe`: If Option 175 is present, walks its TLV sub-options and requires **both** `IPXE_SUBOPT_ISCSI (17) != 0` and `IPXE_SUBOPT_HTTP (19) != 0` (`pxe.rs:37-80`). This ensures stub vendor PXE ROMs (like VirtualBox's built-in minimal iPXE that lacks HTTP/iSCSI extensions) chain-load ICTDiskless's full iPXE first. Falls back to Option 77 `"iPXE"` only if Option 175 is absent.
- `select_boot_file(class, bind_ip, http_boot_port, use_ipxe_efi_fallback)` (`pxe.rs:96-120`):
  - `is_ipxe == true` -> `"http://{bind_ip}:{http_boot_port}/boot.ipxe"`
  - `Bios` -> `"undionly.kpxe"`
  - `EfiX64` -> `"ipxe.efi"` when `use_ipxe_efi_fallback == true`, else `"snponly.efi"`
  - `EfiX64Http` -> `"http://{bind_ip}:{http_boot_port}/boot.ipxe"`

### Modes & Service Entry (`lib.rs`, `proxy.rs`, `full.rs`, `leases.rs`)
- **ProxyDHCP (`proxy.rs`):** Binds `(bind_ip, 67)` (`Discover` -> `Offer`) and `(bind_ip, 4011)` (`Request | Inform` -> `Ack`). Sets `yiaddr = 0.0.0.0`, `siaddr = bind_ip`, Option 43, Option 66/67, and **passes `use_ipxe_efi_fallback = true` at `proxy.rs:30,58`**, serving **`ipxe.efi`** for UEFI x64. Never answers non-PXE packets.
- **Full DHCP (`full.rs` + `leases.rs`):** Binds `(bind_ip, 67)`; manages IP pool `[pool_start..=pool_end]` with SQLite `dhcp_leases`, tentative offers (`60s`), declines (`600s`), and client `fixed_ip` priority. Handles `Discover`, `Request`, `Release`, `Decline`, `Inform`.  
  *(Known inconsistency: `full.rs:142` passes `use_ipxe_efi_fallback = false`, still serving `snponly.efi` for UEFI x64.)*
- `choose_reply_addr`: relays via `giaddr:67`, broadcasts `255.255.255.255:68` when `ciaddr == 0` or broadcast bit set, otherwise unicasts to `ciaddr:68` or source IP `:68`.

---

## 3. Crate: `ictd-tftp` & Custom iPXE Build

**Path:** `crates/ictd-tftp/` (`#![forbid(unsafe_code)]`)  
**Specs:** RFC 1350, RFC 2347, RFC 2348 (`blksize`), RFC 2349 (`tsize`, `timeout`), RFC 7440 (`windowsize`).

- **`packet.rs`:** Opcodes `OP_RRQ=1`, `OP_WRQ=2`, `OP_DATA=3`, `OP_ACK=4`, `OP_ERROR=5`, `OP_OACK=6`.
- **`server.rs`:**
  - `sync_tftp_assets(assets_dir, tftp_dir)` syncs `["undionly.kpxe", "snponly.efi", "ipxe.efi"]`.
  - `sanitize_tftp_path`: rejects `\0`, `:`, `.`, `..`; normalizes `\` -> `/`, lowercases.
  - Binds UDP `bind_ip:69`; preloads `tftp_dir` files into `HashMap<String, Arc<Vec<u8>>>`; rejects all `WRQ` with Error 2 `"Access violation"`.
- **`transfer.rs`:** Negotiates `blksize` (`8..=cfg.max_block_size`, default `512` / max `1468`), `tsize`, `timeout` (`1..=255s`), `windowsize` (`1..=cfg.max_window_size`, default max `16`). Sends `OACK` + waits `ACK(0)` (`MAX_RETRIES = 5`), then streams `DATA` windows on an ephemeral `bind_ip:0` UDP socket, ending with `< blksize` (or 0-byte) final block.

### Custom iPXE Binaries (`tools/ipxe/` & `assets/ipxe/`)
- **Pinned Commit (`tools/ipxe/IPXE_COMMIT`):** `21f9cda4d5fdaa3ccb211bdc1e19ecad391fd6af`
- **`assets/ipxe/SOURCE.txt`:** `iPXE commit 21f9cda4d5fdaa3ccb211bdc1e19ecad391fd6af, built 2026-11-30T01:07:31Z`
- **Build (`tools/ipxe/build.sh` in WSL Ubuntu):** Copies `config/local/{branding.h,console.h,general.h}` (defines `DOWNLOAD_PROTO_HTTP`, `SANBOOT_PROTO_ISCSI`, `NVO_CMD`, `PARAM_CMD`, `SLEEP_CMD`, `REBOOT_CMD`, `POWEROFF_CMD`, `PING_CMD`, `CONSOLE_CMD`; undefines `NET_PROTO_IPV6`; sets branding `"ICTDiskless"` / `"ICTD"`) and builds 3 binaries embedding `tools/ipxe/embed.ipxe`:
  - `undionly.kpxe` (Legacy BIOS) — `85,805` bytes
  - `snponly.efi` (UEFI SNP-only) — `308,224` bytes (`MZ`)
  - `ipxe.efi` (UEFI native PCI NIC drivers + SNP/NII fallback) — `1,171,456` bytes (`MZ`)
- **`tools/ipxe/embed.ipxe`:** Loops with `dhcp`, picks `${proxydhcp/next-server}` else `${next-server}`, and chains `http://${ictd}:8080/boot.ipxe?mac=${netX/mac:hexhyp}&ip=${netX/ip}&platform=${platform}&arch=${buildarch}&uuid=${uuid}&manufacturer=${manufacturer:uristring}&product=${product:uristring}&serial=${serial:uristring}`.

---

## 4. Crate: `ictd-boot`

**Path:** `crates/ictd-boot/` (`#![forbid(unsafe_code)]`)  
**HTTP Boot API:** `axum` router bound to `bind_ip:<http_boot_port>` (default `8080`).

### Endpoints (`src/routes.rs`)
- `GET /health` -> `"ok\n"`
- `GET /boot.ipxe?mac=...&ip=...&platform=...&arch=...&uuid=...&manufacturer=...&product=...&serial=...`
  - Uses infallible lossy query decoding (`parse_raw_query` + `pct_decode`) so arbitrary non-UTF-8 SMBIOS vendor strings never trigger Axum `400` rejections.
  - Missing `mac` returns self-bootstrapping `chain` script.
  - Unknown MAC branches on `config.clients.registration`: `Prompt` -> `register.ipxe`, `Auto` -> `register_auto_client` + `wait.ipxe`, `Closed` -> `disabled.ipxe`.
  - Known MAC touches hardware metadata and runs `prepare_boot(..., from_wait_poll = false)`.
- `GET /register.ipxe?mac=...&name=...&ip=...&platform=...`
  - Rate-limited (`RegisterRateLimiter`: `2s` per-MAC cooldown, `30 req / 60s` global window). Validates/creates client, returns `wait.ipxe` or `register_error.ipxe`.
- `GET /wait.ipxe?mac=...&ip=...&platform=...`
  - Polls `prepare_boot(..., from_wait_poll = true)` and emits `wait.ipxe`, `install.ipxe`, `boot.ipxe`, `disabled.ipxe`, or `error_retry.ipxe`.
- `POST /agent/v1/heartbeat` -> JSON `{ commands }` (`200` / `401` / `404` / `500`).

### iPXE Templates (`src/scripts.rs` & `src/templates/*.ipxe`)
Every interpolated variable is sanitized via `sanitize_ipxe_text` (allows only ASCII alphanumeric, `' '`, `'.'`, `'_'`, `':'`, `'-'`).
- **`boot.ipxe`:** Sets `initiator-iqn`, clears `san-filename`, sets **`set keep-san 1`** (required so iBFT stays populated across Windows UEFI handover), and executes `sanboot iscsi:{{server}}::3260:0:{{target_iqn}}`.
- **`install.ipxe`:** Sets `initiator-iqn`, **`set keep-san 1`**, `sanhook --drive 0x80 iscsi:{{server}}::3260:0:{{target_iqn}}`, pauses `10s`, then `exit` to fall through to Windows setup USB.
- **`register.ipxe` / `register_error.ipxe`:** Interactive `read pcname` + `[y/N]` confirmation.
- **`wait.ipxe`:** Displays `Preparing {{name}} ... ({{progress}})`, sleeps `2s`, chains back to `/wait.ipxe`.
- **`disabled.ipxe` / `error_retry.ipxe`:** 30s pause + local boot `exit`, or 30s error retry loop.

---

## 5. Crate: `ictd-iscsi`

**Path:** `crates/ictd-iscsi/` (`#![forbid(unsafe_code)]`)  
**Specs:** RFC 7143 (iSCSI), SPC-4 / SBC-3 (SCSI), RFC 1994 / MD5 CHAP.

### Architecture & `TargetProvider` (`src/lib.rs`)
Decoupled from SQLite/Core via `TargetProvider`:
- `list_targets_for_ip(peer_ip) -> Vec<String>`
- `resolve_target(target_iqn, peer_ip) -> Result<ResolvedTarget, TargetAuthError>` (`NotFound`, `UnauthorizedIp`, `ChapRequired`, `ChapFailed`)
- `on_session_login(target_iqn, initiator_iqn, peer, tsih) -> watch::Receiver<bool>` (reinstatement watch)
- `on_session_io(tsih, read_bytes, write_bytes)` & `on_session_logout(tsih)`

### Framing, Digests, Params, & Auth (`opcodes.rs`, `pdu.rs`, `digest.rs`, `params.rs`, `login.rs`, `discovery.rs`)
- **PDUs (`pdu.rs`):** 48-byte BHS (`MAX_DATA_SEGMENT_LEN = 16 MiB - 1`, 4-byte zero-padded data segments), optional Castagnoli CRC32C header & padded data digests (`digest.rs`). Typed codecs for all 18 initiator/target PDUs (`NopOut/In`, `ScsiCommand/Response`, `TaskMgmtReq/Resp`, `LoginReq/Resp`, `TextReq/Resp`, `DataOut/In`, `LogoutReq/Resp`, `R2t`, `AsyncMsg`, `Reject`, `SnackReq`).
- **Operational Negotiation (`params.rs`):** Supports `HeaderDigest` & `DataDigest` (`None`/`CRC32C`), `MaxConnections=1`, `InitialR2T=Yes`, `ImmediateData`, initiator/target `MaxRecvDataSegmentLength`, `MaxBurstLength`, `FirstBurstLength`, `DefaultTime2Wait>=2`, `DefaultTime2Retain<=20`, `MaxOutstandingR2T=1`, `DataPDUInOrder=Yes`, `DataSequenceInOrder=Yes`, `ErrorRecoveryLevel=0`, `TargetPortalGroupTag=1`, `TargetAlias`.
- **Login & MD5 CHAP (`login.rs`):** Accumulates multi-PDU (`C=1`) login text up to 64 KiB; enforces `version_min == 0`; handles Security (`CSG=0`) -> Operational (`CSG=1`) -> FullFeature (`NSG=3`) with MD5 CHAP (`CHAP_A=5`, 1-byte ID, 16-byte random challenge, constant-time `MD5(id || secret || challenge)` check).
- **Discovery (`discovery.rs`):** `SendTargets=All|<iqn>` returns `TargetName=<iqn>` + `TargetAddress=<advertise_ip>:<port>,1` filtered to targets allowed for `peer_ip`.

### Connection Loop & Session Management (`session.rs`, `connection.rs`)
- `TsihAllocator` assigns unique `1..=65535` TSIHs; `SessionCleanupGuard` calls `on_session_logout` on drop.
- `run_full_feature` (`connection.rs`): `TCP_NODELAY`, `tokio::select!` over shutdown, session reinstatement `session_cancel`, `session_timeout` (`30s`), `nop_interval` (`10s` `NopIn` ping), and incoming PDUs.
- Write path: supports both `ImmediateData` (up to `FirstBurstLength`) and `R2tPdu` loops (up to `MaxBurstLength`), queueing up to `64` pipelined `ScsiCommand`/`TaskMgmt`/`Text`/`Logout` PDUs arriving mid-R2T.
- **Unfixed logging issue (`connection.rs`):** Excessive `info!` logs remain enabled in production: e.g., line `630` logs every non-read SCSI command + every 500th read (`"SCSI command"`), line `802–809` logs every R2T (`"iSCSI sending R2T for Write"`), line `968–974` logs every Write Data-Out completion, and line `347` logs every 10s NOP-In ping — generating tens of thousands of log lines per boot.

### SCSI Subsystem (`src/scsi/*.rs`) & Loopback Tests
- **Supported CDBs (`cdb.rs`):** `TestUnitReady (0x00)`, `RequestSense (0x03)`, `Inquiry (0x12)`, `ModeSelect6/10 (0x15/0x55)`, `ModeSense6/10 (0x1A/0x5A)`, `StartStopUnit (0x1B)`, `PreventAllowMediumRemoval (0x1E)`, `ReadCapacity10 (0x25)`, `ReadCapacity16 (0x9E SA 0x10)`, `Read10/16 (0x28/0x88)`, `Write10/16 (0x2A/0x8A)`, `Verify10/16 (0x2F/0x8F)`, `SynchronizeCache10/16 (0x35/0x91)`, `ReportLuns (0xA0)`.
- **Identity (`inquiry.rs`, `luns.rs`, `capacity.rs`, `mode.rs`):** Single LUN 0, `"ICTD    "` / `"DisklessDisk    "`, NAA-6 WWN derived via MD5 of `(client_id, target_iqn)`, EVPD `0x00, 0x80, 0x83, 0xB0, 0xB1`, medium rotation rate `1` (non-rotating SSD), caching mode page `0x08` (`WCE=1`), `DPOFUA=0x10` (+ `WP=0x80` if read-only).
- **Disk I/O (`rw.rs`):** Executes `BlockDevice::{read_at, write_at, flush}` via `tokio::task::spawn_blocking`, mapping errors cleanly to SCSI sense codes (`LOGICAL BLOCK ADDRESS OUT OF RANGE`, `WRITE PROTECTED`, `MEDIUM ERROR`, etc.).
- **Tests (`tests/loopback.rs`):** Full TCP loopback tests covering Discovery, Login + MD5 CHAP + invalid target `0x02/0x03`, CRC32C digests, multi-PDU R2T write + FUA, read, sense errors, NOP-Out, TaskMgmt, SNACK Reject, read-only DATA PROTECT, and session reinstatement.
