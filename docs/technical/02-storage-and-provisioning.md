# Technical Reference — `ictd-storage`, `ictd-provision`, and `ictd-prep.ps1`

---

## 1. Crate: `ictd-storage`

**Path:** `crates/ictd-storage/` (`#![forbid(unsafe_code)]`)  
**Dependencies:** `thiserror`, `crc32c`, `sha2`, `uuid`, `parking_lot`, `chrono`, `tracing`, `ictd-common`, `ictd-winapi`.

ICTDiskless implements a **three-layer virtual disk stack** served to clients via `BlockDevice`:

```text
  iSCSI Initiator (Lab PC)
          │
          ▼  (read/write LBAs)
  [ L2 ] OverlayDevice        (per-client/session, RW, NTFS sparse .wb + .wbj + .wbm)
          │  unwritten clusters fall through
          ▼
  [ L1 ] VhdxDevice           (per-client differencing VHDX, RO at runtime; holds hostname + client.json)
          │  unallocated blocks/sectors fall through
          ▼
  [ L0 ] VhdxChain            (shared master chain v00N -> ... -> v001.vhdx, RO, immutable; or ZeroDevice in Install mode)
```

### `src/device.rs` — Core Trait & Positional I/O
- `pub enum StorageError`: `ReadOnly`, `OutOfBounds { offset, len }`, `Unaligned { offset, len }`, `Io(io::Error)`, `InvalidVhdx(String)`, `PendingLog(PathBuf)`, `ChainBroken { child, reason }`, `Unsupported(String)`, `CorruptOverlay(String)`, `WinApi(WinApiError)`.
- `pub trait BlockDevice: Send + Sync`:
  - `logical_block_size() -> u32`, `physical_block_size() -> u32`, `size() -> u64`, `is_read_only() -> bool`
  - `read_at(offset, buf)`, `write_at(offset, buf)`, `flush()`
- `sha256_device(dev: &dyn BlockDevice) -> Result<[u8; 32], StorageError>`: streams the entire virtual disk in `1 MiB` chunks.
- `validate_io`: requires `lbs != 0`, `offset % lbs == 0`, `len % lbs == 0`, and `offset + len <= size`.
- `seek_read_exact` / `seek_write_all`: positional `FileExt::{seek_read, seek_write}` retrying `Interrupted`.

### `src/rawfile.rs` & `src/zero.rs`
- `RawFileDevice`: `BlockDevice` backed by a flat file (512/4096 default sectors; `FILE_SHARE_READ` when read-only).
- `ZeroDevice`: read-only virtual disk returning zeros; used as `lower` for blank `Install` sessions.

---

### MS-VHDX v1 Subsystem (`src/vhdx/`)

ICTDiskless reads and writes MS-VHDX v1 files directly in pure Rust (`#![forbid(unsafe_code)]`) without mounting them on the Windows host.

#### `src/vhdx/guid.rs` — MS-VHDX Mixed-Endian Spec GUIDs
Stored in MS-VHDX little-endian field layout (`Uuid::from_fields(...).to_bytes_le()`):

| Constant | GUID | Purpose |
|----------|------|---------|
| `REGION_BAT` | `2DC27766-F623-4200-9D64-115E9BFD4A08` | Region table entry: Block Allocation Table |
| `REGION_METADATA` | `8B7CA206-4790-4B9A-B8FE-575F050F886E` | Region table entry: Metadata region |
| `META_FILE_PARAMS` | `CAA16737-FA36-4D43-B3B6-33F0AA44E76B` | BlockSize & `LeaveBlocksAllocated`/`HasParent` |
| `META_DISK_SIZE` | `2FA54224-CD1B-4876-B211-5DBED83BF4B8` | Virtual disk capacity (`u64` LE) |
| `META_DISK_ID` | `BECA12AB-B2E6-4523-93EF-C309E000C746` | Virtual disk GUID (`[u8; 16]`) |
| `META_LOGICAL_SECTOR` | `8141BF1D-A96F-4709-BA47-F233A8FAAB5F` | `512` or `4096` (`u32` LE) |
| `META_PHYSICAL_SECTOR` | `CDA348C7-445D-4471-9CC9-E9885251C556` | `512` or `4096` (`u32` LE) |
| `META_PARENT_LOCATOR` | `A8D35F2D-B30B-454D-ABF7-D3D84834AB0C` | Parent locator table *(verified against `virtdisk.dll`)* |
| `PARENT_LOCATOR_VHDX` | `B04AEFB7-D19E-4A81-B789-25B8E9445913` | VHDX locator type identifier |

#### Wire Layout & Parsing (`header.rs`, `region.rs`, `metadata.rs`)
- **File Type Identifier (`0x00000`, 64 KiB):** `0..8` `"vhdxfile"`, `8..520` UTF-16LE Creator string.
- **Header 1 (`0x10000`, 4 KiB) & Header 2 (`0x20000`, 4 KiB):** `"head"` signature, CRC32C at bytes `4..8`, `sequence_number`, `file_write_guid`, `data_write_guid`, `log_guid`, `log_version`, `version == 1`, `log_length`, `log_offset`. `select_current_header` picks the valid CRC header with highest `sequence_number`.
- **Region Table 1 (`0x30000`, 64 KiB) & 2 (`0x40000`, 64 KiB):** `"regi"` signature, CRC32C, `entry_count <= 2047`, 32-byte entries (`guid`, 1 MiB-aligned `file_offset >= 1 MiB`, 1 MiB-aligned `length`, `required`). Rejects duplicate GUIDs, missing BAT/Metadata, or unknown required regions.
- **Metadata Table:** `"metadata"` signature, up to 2047 entries (`item_id`, `item_offset >= 64 KiB`, `item_len`, `flags`). Parses `FileParameters` (`block_size` power of 2 in `1 MiB..=256 MiB`, flags `0x01` LeaveBlocksAllocated / `0x02` HasParent), disk/sector sizes, disk ID, and `ParentLocator` UTF-16LE KV pairs (`parent_linkage`, `parent_linkage2`, `relative_path`, `volume_path`, `absolute_win32_path`).

#### `bat.rs`, `bitmap.rs`, `log.rs`, `parent.rs`, `chain.rs`
- **BAT encoding:** 64-bit LE entry; bits `0..=2` = state (`0` NotPresent, `1` Undefined, `2` Zero, `3` Unmapped, `6` FullyPresent / SbPresent, `7` PartiallyPresent); bits `20..=63` = `file_offset_mb` (`* 1 MiB`).
- **Interleaved sector bitmap math:**
  - `chunk_ratio = ((1u64 << 23) * logical_sector_size) / block_size`
  - `payload_bat_index(b) = b + (b / chunk_ratio)`
  - `bitmap_bat_index(c) = c * (chunk_ratio + 1) + chunk_ratio`
- **`SectorBitmapCache` (`bitmap.rs`):** Lazy `RwLock<HashMap<u64, Arc<Vec<u8>>>>` of 1 MiB bitmap blocks; LSB-first bit order (`byte = s / 8`, `bit = s % 8`); `coalesce_sector_runs` batches contiguous present/absent sectors into single I/O spans.
- **`log.rs`:** No log replay in pure Rust; if `header.log_guid != ZERO_GUID`, returns `StorageError::PendingLog(path)` (callers run `ictd_winapi::normalize_vhdx_log` during import).
- **`parent.rs`:** Resolves parent path checking `relative_path` -> `absolute_win32_path` -> `volume_path`; verifies `parent_linkage` or `parent_linkage2` matches parent's `data_write_guid`.
- **`VhdxChain::open(path)` (`chain.rs`):** Opens child and ancestors read-only (`FILE_SHARE_READ`), enforces `MAX_CHAIN_DEPTH = 64` + canonical cycle check, checks `ensure_no_pending_log`, parent linkage, and matching `virtual_disk_size` & `logical_sector_size`.
- **`detect_firmware(dev)` (`chain.rs`):** Reads first 2 logical sectors; returns `FirmwareKind::Uefi` iff MBR signature `0x55AA`, at least one MBR partition entry has type `0xEE` (protective GPT), and LBA 1 starts with `"EFI PART"`; otherwise `Bios`.

#### `src/vhdx/writer.rs` — Offline VHDX v1 Writer
- `create_dynamic(source, out_path, progress)`: uses `DYNAMIC_BLOCK_SIZE = 32 MiB`, skips all-zero blocks (`PAYLOAD_BLOCK_NOT_PRESENT`), writes non-zero blocks (`PAYLOAD_BLOCK_FULLY_PRESENT`), writes via `<out>.tmp` + `sync_all()` + atomic `rename`.
- `create_differencing(parent_path, dirty_clusters, out_path, progress)`: opens parent via `VhdxChain::open`, uses `DIFFERENCING_BLOCK_SIZE = 2 MiB`, writes `ParentLocator` (`parent_linkage`, `relative_path` if same prefix, `absolute_win32_path`), writes touched 2 MiB blocks (`FULLY_PRESENT` if all valid sectors dirty, else `PARTIALLY_PRESENT` + 1 MiB sector bitmap block per touched chunk), updates BAT & commits via `.tmp` + `rename`.

---

### Writeback Overlay Subsystem (`src/overlay/`)

#### Wire Formats (`format.rs`, `journal.rs`)
- **`.wb` file (`WB_HEADER_SIZE = 4096` bytes):**
  - `0..8`: `b"ICTDWB01"`
  - `8..12`: `version = 1` (`u32` LE)
  - `12..16`: `cluster_size` (`u32` LE; default `4096`)
  - `16..24`: `virtual_size` (`u64` LE)
  - `24..56`: `lower_id` (`[u8; 32]` = SHA-256 of canonical L1 path + L1 `data_write_guid`)
  - `56..64`: `created_utc` (`i64` LE)
  - `64..68`: `flags` (`0` = `Restore`, `1` = `Persistent`, `3` = `Session`)
  - `4096 + virtual_offset`: cluster payload data (NTFS sparse via `FSCTL_SET_SPARSE`)
- **`.wbj` journal:** No header; stream of 12-byte LE records `[first_cluster: u64, count: u32]`. Trailing partial `<12`-byte record on crash is truncated safely on open.
- **`.wbm` bitmap checkpoint:** `0..8` `b"ICTDWBM1"`, `8..16` `num_clusters: u64` LE, packed LSB-first `u64` bitmap words, trailing 4-byte CRC32C LE. Written via `.wbm.tmp` + `sync_all()` + rename.

#### `src/overlay/mod.rs` — `OverlayDevice`
- Modes: `OverlayMode::{Restore, Persistent, Session}`. `Restore` skips fsync on flush; `Persistent`/`Session` flush `.wb` + `.wbj` and auto-checkpoint `.wbm` (truncating `.wbj`) every `JOURNAL_CHECKPOINT_RECORDS = 4096` records.
- If an existing `.wb`'s `lower_id`, `cluster_size`, or `virtual_size` does not match, `OverlayDevice::open_or_create` logs a warning, calls `reset_files` (removing `.wb`, `.wbj`, `.wbm`, `.wbm.tmp`), and recreates it.
- Partial-cluster writes synchronize on `rmw_locks[cluster_idx % 256]`: dirty clusters overwrite in place; clean clusters read-modify-write from `lower` before marking dirty.
- `iter_dirty_clusters()` yields `(byte_offset, cluster_bytes)` in ascending order for `create_dynamic` / `create_differencing` session commits.

---

## 2. Crate: `ictd-provision`

**Path:** `crates/ictd-provision/` (`#![forbid(unsafe_code)]`)  
**Dependencies:** `thiserror`, `serde`, `serde_json`, `parking_lot`, `tracing`, `ictd-common`, `ictd-winapi`.

### Modules
- **`src/lib.rs`**:
  - `ProvisionError`: `CreateVhd`, `Attach`, `DiskOnline`, `NoWindowsVolume`, `HiveLoad`, `HiveWrite`, `Io { path, source }` (`Display`: `"I/O error on {path}: {source}"`), `Serialize`, `Detach`, `QueueClosed`, `ClientRunning(i64)`.
  - `ProvisionStatus` (`#[serde(tag = "state", rename_all = "snake_case")]`): `Pending`, `InProgress { step }`, `Ready`, `Failed { reason }`.
- **`src/layer.rs`**: `client_layer_path(clients_dir, client_id, slug, version)` -> `<clients_dir>\<client_id:04>\layer-<slug>-v<version:03>.vhdx`.
- **`src/inject.rs`**: `provision_client_layer_with_progress`:
  1. Remove `old_layer_path` (if different) and create parent dirs; call `create_differencing_vhdx(parent_vhdx, layer_path)`.
  2. `open_vhdx(&layer_path, false)` -> `vhd.attach(false, true)` (no drive letter) -> `physical_path()`.
  3. `get_disk_number` -> `bring_disk_online`.
  4. `find_windows_volume(disk_number, timeout)` (default `15s`).
  5. `ictd_winapi::hive::inject_hostname(<vol>\Windows\System32\config\SYSTEM, client_name)`.
  6. Write `<vol>\ProgramData\ICTDiskless\client.json` (`server`, `port`, `client_id`, `name`, `token`) + `sync_all()`.
  7. `vhd.detach()` + drop RAII handle.
- **`src/validate.rs`**: `validate_windows_image(vhdx_path)` attaches image read-only, copies `SYSTEM` (+ optional `SYSTEM.LOG1`/`.LOG2`) to `%TEMP%\ictd-hive-inspect-*` (clearing read-only attributes so `RegLoadKeyW` can open cleanly), calls `inspect_system_hive`, checks `hiberfil.sys`, `pagefile.sys`, `Program Files\ICTDiskless\ictd-agent.exe`, and returns `ImageValidationReport { errors, warnings, has_agent }`:
  - **Blocking Errors:** `Services\iScsiPrt\Start != 0` (fallback `msiscsi\Start`), `HiberbootEnabled != 0`, or `hiberfil.sys` present.
  - **Non-blocking Warnings:** `pagefile.sys` present, or `ictd-agent.exe` missing.
- **`src/queue.rs`**: `ProvisionQueue` wraps a single dedicated worker OS thread consuming `QueueMsg::Job(ProvisionRequest)` / `Shutdown`, guaranteeing at most one host `virtdisk` attach at any instant and invoking `on_complete(client_id, Result<ProvisionOutcome, String>)`.

---

## 3. Master Image Preparation Script: `tools/image-prep/ictd-prep.ps1`

**Parameters:** `-EnableIscsiBoot` (switch), `-Finalize` (switch), `-AgentExePath` (`".\ictd-agent.exe"`). Requires elevated Administrator (`Assert-Administrator`, lines 46–52, 71).

| Step | Lines | Action | Registry / System Target |
|------|-------|--------|--------------------------|
| 1 | 73–79 | Disable hibernation & Fast Startup | `powercfg.exe /h off`; `...\Session Manager\Power\HiberbootEnabled = 0` |
| 2 | 81–97 | Disable automatic/existing pagefiles | `Win32_ComputerSystem.AutomaticManagedPagefile = $false`; delete `Win32_PageFileSetting`; `Memory Management\PagingFiles = @()` |
| 3 | 99–106 | Disable System Restore | `Disable-ComputerRestore -Drive "C:\"` |
| 4 | 108–115 | Disable scheduled defrag | `schtasks /Change /TN "\Microsoft\Windows\Defrag\ScheduledDefrag" /Disable` |
| 5 | 117–148 | Disable NIC power management | `Disable-NetAdapterPowerManagement`; `{4d36e972-...}\<idx>\PnPCapabilities = 24` |
| 6 | 150–180 | Disable Energy-Efficient Ethernet | Sets `*EEE`, `EEE`, `*GreenEthernet` to `0` |
| 7 | 182–185 | Non-interactive boot recovery | `bcdedit /set {default} recoveryenabled No` & `bootstatuspolicy IgnoreAllFailures` |
| 8 | 187–191 | Disable automatic Windows Update | `...\Policies\Microsoft\Windows\WindowsUpdate\AU\NoAutoUpdate = 1`, `AUOptions = 2` |
| 9 | 193–218 | Tune MSiSCSI timeouts | `{4D36E97B-...}\<idx>\Parameters`: `MaxRequestHoldTime = 120`, `LinkDownTime = 30` |
| 10 | 220–229 | Disable Defender catchup scans | `Set-MpPreference -DisableCatchupFullScan $true -DisableCatchupQuickScan $true` |
| 11 | 231–273 | `-EnableIscsiBoot` driver boot-start | Checks `msiscsi.sys`; sets `Services\iScsiPrt\Start = 0`, `Services\MSiSCSI\Start = 2`, active physical NIC service `Start = 0` |
| 12 | 275–301 | Install client agent | Copies `$AgentExePath` to `C:\Program Files\ICTDiskless\ictd-agent.exe`, runs `install-service`, configures 5s restart recovery |
| 13 | 303–333 | `-Finalize` cleanup | Clears `$env:TEMP`, `C:\Windows\Temp`, `wevtutil` event logs, DNS cache, and removes any residual `C:\ProgramData\ICTDiskless\client.json` |

### Observed Gaps in `ictd-prep.ps1`
- Does **not** set `BootFlags = 1` (`DWORD`) on `Services\iScsiPrt` or the active NIC driver service (manual step added during LTSC bring-up).
- Does **not** configure `*PhysicalMediaType = 14` or disable VirtIO/NIC offloads (`*NdisPoll`, `*RSS`, `*RscIPv4`).
- Does **not** force a reboot before deleting `pagefile.sys` — if capture occurs without rebooting first after Step 2, `pagefile.sys` still exists on disk and triggers a validation warning.
