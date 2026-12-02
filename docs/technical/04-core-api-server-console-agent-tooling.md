# Technical Reference — Core Orchestration, Admin REST API, Server, GUI Console, Client Agent & Tooling

---

## 1. Crate: `ictd-core`

**Path:** `crates/ictd-core/` (`#![forbid(unsafe_code)]`)  
Orchestrates `ictd-db`, `ictd-storage`, `ictd-provision`, `ictd-iscsi`, and `ictd-winapi`.

### `src/state.rs` & `src/jobs.rs` & `src/wol.rs`
- `ClientRuntimeState`: tracks `status: ClientStatus`, `provision: ProvisionStatus`, `active_image_name`, `active_version`, `logged_in_user`, `hostname_mismatch`, `bytes_read`, `bytes_written`, `writeback_bytes`, `last_error`.
- `ServiceStatuses`: health of `dhcp`, `tftp`, `http_boot`, `iscsi`, `admin_api`.
- `BootPrepareOutcome`: `Ready(BootPlan)`, `Provisioning { client_name, progress }`, `Disabled`, `Error { message }`.
- `JobManager` (`jobs.rs`): tracks background jobs (`job-1`, `job-2`, ...) with `JobState::{Pending, Running, Done, Failed}`, `percent (0..=100)`, `message`, and `spawn_blocking_job`.
- `wol.rs`: `build_magic_packet(mac)` (`6 x 0xFF` + `16 x MAC`) + `send_wol(bind_ip, mac)` UDP broadcast to `255.255.255.255:9`.

### `src/sessions.rs` — `SessionRegistry`
Implements `ictd_iscsi::TargetProvider`:
- Holds registered `TargetEntry` objects (`TargetKind::{Client, Install, Edit}` with `allowed_ip`, `device: Arc<dyn BlockDevice>`, optional CHAP credentials), live sessions by `tsih`, login counts per target IQN (`login_seq <= 1` -> `BootingFirmware`; `>= 2` -> `BootingWindows`), per-client I/O atomic totals, and `last_session_ended`.
- `unregister_client_targets(client_id)`: drops all `TargetEntry` entries belonging to `client_id` so the underlying `OverlayDevice` / `VhdxDevice` OS file handles close immediately before writeback reset, re-provisioning, or client deletion (preventing Windows `os error 32`).
- `on_session_login`: implements RFC 7143 session reinstatement by cancelling older live sessions matching `(target_iqn, initiator_iqn)` via `cancel_tx`.

### `src/image_manager.rs` — `ImageManager`
- Maintains `vhdx_cache: RwLock<HashMap<PathBuf, Arc<VhdxDevice>>>` (`open_cached_vhdx`, `invalidate_cached_vhdx`).
- `resolve_image_for_client`: precedence `client.image_id` -> `group.image_id` -> `default_image` (lowest image ID with active version).
- `start_import_job` (`"image.import"`): opens `VhdxChain` (normalizing `PendingLog` automatically via `ictd_winapi::normalize_vhdx_log`), rejects differencing children (`has_parent()`) and non-512B logical sectors, detects UEFI/BIOS via `detect_firmware`, copies (`4 MiB` chunks) or moves to `<data_dir>\images\<slug>\v001.vhdx`, sets `ReadOnly`, runs `validate_windows_image` (unless `skip_validation`), and records v1 in SQLite.
- `start_session` / `start_commit_session_job` / `discard_session`:
  - **Edit session (`kind = "edit"`):** overlays `OverlayMode::Session` at `<image_dir>\session\edit.wb` on top of active `vNNN.vhdx`. On commit (`"session.commit"`), extracts dirty clusters via `iter_dirty_clusters`, writes a new differencing child `v{next:03}.vhdx` via `ictd_storage::create_differencing`, sets `ReadOnly`, verifies `VhdxChain::open`, optionally activates, and deletes session overlay files.
  - **Install session (`kind = "install"`):** overlays `OverlayMode::Session` (`16..=2048` GiB, default `80` GiB) over `ZeroDevice`. On commit, writes standalone dynamic `vNNN.vhdx` via `ictd_storage::create_dynamic`, auto-detects firmware, updates `images.firmware`, and activates if requested or first version.
- `retire_version` / `activate_version`: DB checks + cache invalidation.

### `src/client_manager.rs` — `ClientManager`
- Constants: `AGENT_COMMAND_TTL = 300s`, `OFFLINE_TIMEOUT = 30s`, `sweeper` ticks every `5s`.
- `prepare_boot(client, ip, boot_firmware, from_wait_poll)` hot path:
  1. Rejects disabled clients (`BootPrepareOutcome::Disabled`).
  2. Checks for an open `install`/`edit` session bound to `client.id`; if found, closes stale sessions and registers `TargetKind::{Install, Edit}` target IQN in `ClientMode::Persistent`.
  3. Resolves assigned/group/default image & checks firmware compatibility (`image.firmware == boot_firmware`).
  4. When `!from_wait_poll` (fresh `/boot.ipxe` boot): closes existing client sessions, calls `sessions.unregister_client_targets(client.id)` to release file handles, and if `ClientMode::Restore`, resets `writeback.{wb,wbj,wbm}`.
  5. Checks L1 freshness (`layer_version_id == active_ver.id && layer_name == client.name && layer_path.is_file()`). If stale/missing, enqueues `ProvisionRequest` into the serialized `ProvisionQueue` (`on_provision_complete` updates DB + runtime state).
  6. Opens cached L1 VHDX, computes `lower_id`, opens/creates `OverlayDevice` (`Restore` or `Persistent`), registers `TargetKind::Client` IQN in `SessionRegistry`, returns `BootPrepareOutcome::Ready(BootPlan)`.
- `handle_agent_heartbeat`: constant-time verifies `agent_token`, checks hostname mismatch, sets status `Online` + `logged_in_user`, drains unexpired queued commands (`AgentCommand::{Reboot, Shutdown, Logoff, Message}`).
- `update_client`: clears stale runtime `active_image_name`/`active_version` if `image_id` or `group_id` changes.

---

## 2. Crate: `ictd-api`

**Path:** `crates/ictd-api/` (`#![forbid(unsafe_code)]`)  
**Binding:** Strictly `127.0.0.1:<admin_api_port>` (default `9180`), protected by `require_bearer_token` (`auth.rs`, constant-time check against `admin.token`). Errors return `ApiErrorEnvelope { error: { code, message } }`.

### REST Endpoint Reference (`src/routes.rs`, `src/dto.rs`)

| Method | Path | Response / Notes |
|--------|------|------------------|
| `GET` | `/api/v1/status` | `200` `StatusResponse` (`version`, `uptime_secs`, `bind_ip`, `services`, counts) |
| `GET` | `/api/v1/clients` | `200` `Vec<ClientDto>` |
| `POST` | `/api/v1/clients` | `201` `ClientDto` (`CreateClientRequest { mac, name, image_id?, mode? }`) |
| `PATCH` | `/api/v1/clients/{id}` | `200` `ClientDto` (`UpdateClientRequest`) |
| `DELETE` | `/api/v1/clients/{id}` | `204` (requires offline & no live session) |
| `POST` | `/api/v1/clients/{id}/actions/{action}` | `204`; `{action}`: `reset-writeback`, `reprovision`, `wake`, `reboot`, `shutdown`, `logoff`, `message` |
| `GET` | `/api/v1/images` | `200` `Vec<ImageDto>` (includes `versions` & `sessions`) |
| `POST` | `/api/v1/images` | `201` `ImageDto` (`CreateEmptyImageRequest { slug, display_name, firmware }`) |
| `POST` | `/api/v1/images/import` | `202` `JobStartedResponse { job_id }` (`ImportImageRequest`) |
| `POST` | `/api/v1/images/{id}/versions/{vid}/activate` | `204` |
| `POST` | `/api/v1/images/{id}/versions/{vid}/retire` | `204` (`409` if active/referenced) |
| `POST` | `/api/v1/images/{id}/prepare-clients` | `200` `{"queued": usize}` |
| `POST` | `/api/v1/images/{id}/sessions` | `201` `ImageSessionDto` (`StartSessionRequest { kind, client_id, size_gb? }`) |
| `POST` | `/api/v1/images/{id}/sessions/{sid}/commit` | `202` `JobStartedResponse` (`CommitSessionRequest { comment?, activate }`) |
| `POST` | `/api/v1/images/{id}/sessions/{sid}/discard` | `204` |
| `GET` | `/api/v1/jobs/{id}` | `200` `JobStatusDto` |
| `GET` | `/api/v1/events?after_id=&limit=` | `200` `Vec<EventDto>` (default `limit = 100`) |
| `GET` | `/api/v1/network/interfaces` | `200` `Vec<InterfaceDto>` |
| `GET` | `/api/v1/settings` | `200` `SettingsResponse { config, restart_required: false }` |
| `PUT` | `/api/v1/settings` | `200` `SettingsResponse` (computes `restart_required` on bind/port/DHCP/TFTP/iSCSI change) |
| `GET` | `/api/v1/groups` | `200` `Vec<GroupDto>` |
| `POST` | `/api/v1/groups` | `201` `GroupDto` |
| `PATCH` | `/api/v1/groups/{id}` | `200` `GroupDto` |
| `DELETE` | `/api/v1/groups/{id}` | `204` |

---

## 3. Crate: `ictd-server`

**Path:** `crates/ictd-server/` (`#![forbid(unsafe_code)]`)  
**Binary:** `ictd-server.exe`

### CLI (`src/cli.rs` & `src/main.rs`)
Global option `--config-dir <DIR>` + subcommands:
- `run`: foreground console server with Ctrl+C graceful shutdown.
- `check`: validates config/data dirs, elevation, firewall rules, adapters, selected `bind_ip`, and UDP `67/4011/69` + TCP `8080/3260/9180` availability.
- `service`: Windows Service Control Manager entry (`SERVICE_NAME = "ICTDiskless"`).
- `install-service` / `uninstall-service`: installs delayed auto-start LocalSystem service with 5s/15s/30s failure restart recovery (`src/service.rs`).
- `firewall --add` / `firewall --remove`: configures Windows Defender Firewall rules via `ictd_winapi`.
- `dev make-fixtures <dir>`: creates 64 MiB test `base-dynamic.vhdx` + `child-diff.vhdx`.
- `dev hash-disk <path>`: opens `VhdxChain`, reports virtual size, sector geometry, `DataWriteGuid`, `FirmwareKind`, and full-disk SHA-256.

### Startup & Equivalence Test (`src/app.rs` & `tests/vhdx_virtdisk_equivalence.rs`)
`run_server_until_shutdown` initializes paths/config/logging, secures `admin.token` ACL, picks `bind_ip`, syncs TFTP binaries from `assets/ipxe/`, opens SQLite, starts the 5 listeners (`ictd-dhcp`, `ictd-tftp`, `ictd-iscsi`, `ictd-boot`, `ictd-api`), bridges DHCP boot events, and spawns the 5s client sweeper.  
`tests/vhdx_virtdisk_equivalence.rs` (`#[ignore = "requires admin"]`) proves `VhdxChain::open` produces bit-for-bit identical SHA-256 digests against attached Windows `\\.\PhysicalDriveN` for both dynamic and differencing VHDX chains.

---

## 4. Crate: `ictd-console`

**Path:** `crates/ictd-console/` (`#![forbid(unsafe_code)]`)  
**Binary:** `ictd-console.exe` (`eframe` / `egui` native GUI, `ureq` REST client).

- **Startup & Auto-Elevation (`startup.rs`, `main.rs`):** Loads port from `config.toml` and Bearer token from `admin.token` (locked to Admins/SYSTEM). If reading `admin.token` fails with `PermissionDenied` and `!is_elevated()`, triggers `ictd_winapi::relaunch_elevated()` (UAC prompt).
- **Concurrency (`app.rs`, `commands.rs`, `api_client.rs`, `state.rs`):** Background poller thread refreshes status, clients, images, events (200), interfaces, settings, tracked jobs, and firewall state every 1s–10s and computes I/O throughput `io_history_mb_s`; background worker executes `ConsoleCommand` actions over `ApiClient`.
- **Views (`src/views/*.rs`):**
  - `dashboard.rs`: server status, 5 service health cards, client count cards, live R/W MB & MB/s, recent events.
  - `clients.rs`: filterable table, inline badges (`MISMATCH`, `DISABLED`), pre-register/rename/message modals, image reassignment, Reset Writeback, Re-provision, Wake-on-LAN, Reboot/Shutdown, RFC 4180 CSV export.
  - `images.rs`: jobs progress strip, VHDX import (`move_file`, `skip_validation`), empty image creation, `Start Install/Edit Session`, version hierarchy (`Activate`/`Retire`), `Prepare All Clients`, `Commit`/`Discard` session modals.
  - `network.rs`: NIC `bind_ip` picker, Proxy/Full/Off DHCP settings, ports/TFTP settings, Firewall rule status & one-click rule creation.
  - `logs.rs`: searchable, level-filtered event table.
  - `settings.rs`: client registration policy, `auto_name_pattern`, `default_mode`, `unknown_client_action`, `log_level`.
  - `wizard.rs`: 3-step Setup Wizard (`Nic` -> `Dhcp` -> `Image`), auto-opens on first run when `bind_ip == 0.0.0.0` or no images exist.

---

## 5. Crate: `ictd-agent`

**Path:** `crates/ictd-agent/` (`#![forbid(unsafe_code)]`)  
**Binary:** `ictd-agent.exe`

- **CLI & Service (`main.rs`, `service.rs`):** Supports `run`, `service`, `install-service` (`SERVICE_NAME = "ICTDisklessAgent"`), `uninstall-service`; logs to `C:\ProgramData\ICTDiskless\logs\ictd-agent.log`.
- **Identity (`config.rs`):** Reads `C:\ProgramData\ICTDiskless\client.json` (or `ICTD_CLIENT_JSON`). If missing (Edit/Master image), cleanly idles until shutdown so a technician editing a master image is never rebooted remotely.
- **Heartbeat & Remote Commands (`heartbeat.rs`, `commands.rs`):**
  - Every `15s`, `POST`s `{ client_id, token, hostname, ip, uptime_s, user, hostname_mismatch }` to `http://<server>:<port>/agent/v1/heartbeat`.
  - Executes returned commands: `reboot` (`shutdown.exe /r /t 5 /f`), `shutdown` (`shutdown.exe /s /t 5 /f`), `logoff` (`shutdown.exe /l`), `message` (`msg.exe * <text>`).

---

## 6. Installer, CI & Lab Tooling

| File | Purpose |
|------|---------|
| [installer/ictd.iss](../../installer/ictd.iss) | Inno Setup 6 installer (`ICTDiskless-Setup-0.1.0.exe`): custom `DataDirPage` (`D:\ICTDiskless`), installs 3 binaries + iPXE assets + `ictd-prep.ps1`, registers service + firewall, optional Defender exclusion & High Performance power plan |
| [tools/dev/ci.ps1](../../tools/dev/ci.ps1) | Runs `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` |
| [tools/lab/New-IctdTestLab.ps1](../../tools/lab/New-IctdTestLab.ps1) | Creates Hyper-V internal switch `ICTD-Lab` (`192.168.100.1/24`), `ictd-uefi-01` (Gen2, Secure Boot Off), `ictd-bios-01` (Gen1, Legacy PXE NIC) |
| [tests/e2e/README.md](../../tests/e2e/README.md) | E1–E12 MVP acceptance checklist + Phase 8 agent checks |
| [docs/user-guide.md](../user-guide.md) | Lab administrator handbook (networking, master capture, naming, Restore vs Persistent, Edit Mode, iPXE GPLv2 notice) |
