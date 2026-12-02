# Technical Reference — `ictd-common`, `ictd-db`, and `ictd-winapi`

---

## 1. Crate: `ictd-common`

**Path:** `crates/ictd-common/` (`#![forbid(unsafe_code)]`)  
**Dependencies:** `thiserror`, `serde`, `toml`, `tracing`, `tracing-subscriber`, `tracing-appender`, `rand`, `hex`.

### `src/lib.rs`
Re-exports: `ClientName`, `ClientNameError`, `ClientMode`, `ClientsConfig`, `Config`, `DhcpConfig`, `DhcpMode`, `IscsiConfig`, `RegistrationMode`, `ServerConfig`, `StorageConfig`, `TftpConfig`, `UnknownClientAction`, `CommonError`, `ClientStatus`, `EventLevel`, `FirmwareKind`, `ServerEvent`, `ServiceHealth`, `Mac`, `MacParseError`, `AppPaths`.  
*(Submodules `iqn`, `logging`, `paths::resolve_config_dir`, and `config::load_or_create_admin_token` are accessed via module paths.)*

### `src/error.rs`
```rust
pub enum CommonError {
    Io { path: PathBuf, source: std::io::Error },
    ConfigParse { path: PathBuf, source: Box<toml::de::Error> },
    ConfigSerialize(toml::ser::Error),
    InvalidConfig(String),
    LoggingInit(String),
    InvalidToken(PathBuf),
}
```

### `src/mac.rs`
Canonical 6-byte MAC address (`struct Mac([u8; 6])`, `MacParseError(pub String)`):
- `Mac::parse(input)`: trims and accepts `xx-xx-xx-xx-xx-xx`, `xx:xx:xx:xx:xx:xx`, `xxxx.xxxx.xxxx`, or 12 raw hex chars (`xxxxxxxxxxxx`), case-insensitive.
- `Display`: lowercase hyphen-delimited `xx-xx-xx-xx-xx-xx`.
- `to_raw_hex()`: 12 lowercase hex chars without separators (used in initiator IQN).

### `src/client_name.rs`
Validated NetBIOS computer name (`pub struct ClientName(String)`):
- `ClientNameError`: `Empty`, `TooLong(String)`, `InvalidCharacters(String)`, `LeadingOrTrailingHyphen(String)`, `AllDigits(String)`, `Reserved(String)`.
- Rules in `ClientName::parse(raw)`:
  1. Trim whitespace; non-empty; `len <= 15`.
  2. Only ASCII alphanumeric or `-`; cannot start or end with `-`; cannot be all ASCII digits.
  3. Uppercased via `to_ascii_uppercase()`.
  4. Rejects `RESERVED_NAMES`: `["LOCALHOST", "ANONYMOUS", "BATCH", "BUILTIN", "DIALUP", "GATEWAY", "GROUP", "INTERACTIVE", "INTERNET", "NETWORK", "NULL", "SERVER", "SERVICE", "SYSTEM", "USERS", "WORLD"]`.
- `Serialize`/`Deserialize` validates on deserialization.

### `src/iqn.rs`
- `target_client_iqn(prefix, client_id)` -> `"{prefix}:client.{client_id:04}"`
- `target_session_iqn(prefix, session_id)` -> `"{prefix}:session.{session_id}"`
- `initiator_iqn(prefix, mac)` -> `"{prefix}:initiator.{}"` using `mac.to_raw_hex()`

### `src/events.rs`
- `ClientStatus` (`serde(rename_all = "snake_case")`): `Offline` (default), `Pxe`, `Registering`, `Provisioning`, `BootingFirmware`, `BootingWindows`, `Online`, `Error`.
- `FirmwareKind` (`serde(rename_all = "lowercase")`): `Bios`, `Uefi`. `from_platform_str`: `"bios" | "pcbios"` -> `Bios`; `"uefi" | "efi"` -> `Uefi`.
- `EventLevel` (`serde(rename_all = "lowercase")`): `Info`, `Warn`, `Error`.
- `ServerEvent` (`#[serde(tag = "type", rename_all = "snake_case")]`):
  - `ClientStatusChanged { client_id, mac, status }`
  - `ClientRegistered { client_id, mac, name }`
  - `Log { level, client_id, kind, message }`
- `ServiceHealth` (`#[serde(tag = "state", rename_all = "snake_case")]`): `Stopped` (default), `Disabled`, `Running { bind }`, `Error { message, hint }`.

### `src/paths.rs`
- Constants: `DEFAULT_CONFIG_DIR = r"C:\ProgramData\ICTDiskless"`, `DEFAULT_DATA_DIR = r"D:\ICTDiskless"`, `ENV_CONFIG_DIR = "ICTD_CONFIG_DIR"`.
- `resolve_config_dir(override_dir: Option<&Path>) -> PathBuf`: precedence `override_dir` > non-empty `ICTD_CONFIG_DIR` > `DEFAULT_CONFIG_DIR`.
- `AppPaths { config_dir, data_dir }`: helpers for `config_file()`, `admin_token_file()`, `images_dir()`, `image_dir(slug)`, `clients_dir()`, `client_dir(client_id)`, `tftp_dir()`, `db_dir()`, `db_file()`, `logs_dir()`, `tmp_dir()`, `ensure_dirs()`.

### `src/config.rs`
TOML config structs (`#[serde(default)]` everywhere):

| Section | Field | Default Value |
|---------|-------|---------------|
| `ServerConfig` | `data_dir` | `D:\ICTDiskless` |
| | `bind_ip` | `0.0.0.0` (auto-picks lab adapter if unspecified) |
| | `http_boot_port` | `8080` |
| | `admin_api_port` | `9180` |
| | `log_level` | `"info"` |
| `DhcpConfig` | `mode` (`DhcpMode`: `Off`, `Proxy`, `Full`) | `Proxy` |
| | `pool_start` / `pool_end` | `192.168.100.100` / `192.168.100.250` |
| | `subnet_mask` / `router` | `255.255.255.0` / `192.168.100.1` |
| | `dns` | `["192.168.100.1", "8.8.8.8"]` |
| | `lease_seconds` / `fixed_ip_per_client` | `86400` / `true` |
| `TftpConfig` | `enabled` / `max_block_size` / `max_window_size` | `true` / `1468` / `16` |
| `IscsiConfig` | `port` / `iqn_prefix` | `3260` / `"iqn.2026-11.id.ictdiskless"` |
| | `max_recv_data_segment_length` | `262144` (256 KiB) |
| | `max_burst_length` / `first_burst_length` | `1048576` (1 MiB) / `262144` (256 KiB) |
| | `require_chap` | `false` |
| | `nop_interval_secs` / `session_timeout_secs` | `10` / `30` |
| `StorageConfig` | `writeback_cluster_size` | `4096` |
| | `io_threads` / `app_cache_mb` | `8` / `0` |
| `ClientsConfig` | `registration` (`Prompt`/`Auto`/`Closed`) | `Prompt` |
| | `auto_name_pattern` | `"PC-{n:02}"` |
| | `default_mode` (`ClientMode`: `Restore`/`Persistent`) | `Restore` |
| | `allow_rename_at_boot` | `false` |
| | `unknown_client_action` (`Prompt`/`LocalBoot`/`Poweroff`) | `Prompt` |

- `Config::validate()`: verifies `http_boot_port != 0`, `admin_api_port != 0`, `http_boot_port != admin_api_port`; in `Full` DHCP checks `pool_start <= pool_end` and `lease_seconds >= 60`; checks `512 <= tftp.max_block_size <= 65464`, `tftp.max_window_size >= 1`, `!iscsi.iqn_prefix.trim().is_empty()`, `writeback_cluster_size.is_power_of_two() && >= 512`. *(Note: does not validate `iscsi.port != 0` or `io_threads > 0`.)*
- `Config::save_atomic(path)`: validates, writes to `.toml.tmp`, removes existing `path`, renames `.toml.tmp` -> `path`.
- `load_or_create_admin_token(path)`: trims existing file and enforces `len >= 32`; otherwise generates 32 random bytes (64 lowercase hex chars + `\n`) via `.token.tmp` + rename.

### `src/logging.rs`
`init_logging(logs_dir, level)` initializes dual layers via `try_init()`:
- Console stdout layer (targets enabled)
- Non-blocking daily rolling file appender with prefix `"ictd-server.log"` (`no ANSI`, targets enabled)
- `EnvFilter` honors `RUST_LOG` first, falling back to `config.server.log_level`.

---

## 2. Crate: `ictd-db`

**Path:** `crates/ictd-db/` (`#![forbid(unsafe_code)]`)  
**Dependencies:** `rusqlite` (bundled), `parking_lot`, `chrono`, `thiserror`, `ictd-common`.

### `src/lib.rs`
- `pub enum DbError`: `Sqlite(rusqlite::Error)`, `Io(io::Error)`, `NameTaken { name }`, `MacTaken { mac }`, `Conflict(String)`, `NotFound(String)`, `CorruptData(String)`.
- `pub struct Database { conn: Mutex<Connection> }`:
  - `open(path)` / `open_in_memory()`: sets `PRAGMA journal_mode = WAL`, `PRAGMA foreign_keys = ON`, `busy_timeout(5s)`, and runs `MIGRATION_0001` if `schema_version` table is absent.

### `src/migrations/0001_init.sql`

```sql
CREATE TABLE schema_version (version INTEGER NOT NULL);
INSERT INTO schema_version(version) VALUES (1);

CREATE TABLE images (
  id                INTEGER PRIMARY KEY,
  slug              TEXT NOT NULL UNIQUE,
  display_name      TEXT NOT NULL,
  firmware          TEXT NOT NULL CHECK (firmware IN ('bios','uefi')),
  active_version_id INTEGER REFERENCES image_versions(id),
  created_at        TEXT NOT NULL,
  notes             TEXT
);

CREATE TABLE image_versions (
  id                INTEGER PRIMARY KEY,
  image_id          INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
  version           INTEGER NOT NULL,
  file_path         TEXT NOT NULL,
  parent_version_id INTEGER REFERENCES image_versions(id),
  data_write_guid   TEXT NOT NULL,
  virtual_size      INTEGER NOT NULL,
  logical_sector    INTEGER NOT NULL,
  state             TEXT NOT NULL CHECK (state IN ('sealed','retired')),
  created_at        TEXT NOT NULL,
  comment           TEXT,
  UNIQUE (image_id, version)
);

CREATE TABLE image_sessions (
  id              INTEGER PRIMARY KEY,
  image_id        INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
  kind            TEXT NOT NULL CHECK (kind IN ('install','edit')),
  base_version_id INTEGER REFERENCES image_versions(id),
  client_id       INTEGER NOT NULL REFERENCES clients(id),
  overlay_path    TEXT NOT NULL,
  virtual_size    INTEGER NOT NULL,
  state           TEXT NOT NULL CHECK (state IN ('open','committing','committed','discarded')),
  created_at      TEXT NOT NULL
);

CREATE TABLE groups (
  id           INTEGER PRIMARY KEY,
  name         TEXT NOT NULL UNIQUE,
  image_id     INTEGER REFERENCES images(id),
  default_mode TEXT NOT NULL DEFAULT 'restore'
);

CREATE TABLE clients (
  id               INTEGER PRIMARY KEY,
  mac              TEXT NOT NULL UNIQUE,
  name             TEXT NOT NULL UNIQUE COLLATE NOCASE,
  group_id         INTEGER REFERENCES groups(id),
  image_id         INTEGER REFERENCES images(id),
  mode             TEXT NOT NULL DEFAULT 'restore' CHECK (mode IN ('restore','persistent')),
  enabled          INTEGER NOT NULL DEFAULT 1,
  fixed_ip         TEXT,
  firmware         TEXT,
  smbios_uuid      TEXT,
  manufacturer     TEXT,
  product          TEXT,
  serial           TEXT,
  layer_version_id INTEGER REFERENCES image_versions(id),
  layer_path       TEXT,
  layer_name       TEXT,
  agent_token      TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  last_boot_at     TEXT,
  last_seen_at     TEXT,
  last_ip          TEXT,
  notes            TEXT
);

CREATE TABLE dhcp_leases (
  mac        TEXT PRIMARY KEY,
  ip         TEXT NOT NULL UNIQUE,
  expires_at TEXT NOT NULL
);

CREATE TABLE events (
  id         INTEGER PRIMARY KEY,
  ts         TEXT NOT NULL,
  level      TEXT NOT NULL,
  client_id  INTEGER REFERENCES clients(id) ON DELETE SET NULL,
  kind       TEXT NOT NULL,
  message    TEXT NOT NULL
);
CREATE INDEX idx_events_ts ON events(ts);
```

### Repository Methods
- **`src/clients.rs`**: `ClientRow`, `NewClient`, `ClientUpdate` (`Option<Option<i64>>` for tri-state clearing), `BootMetadataPatch<'a>`. Operations: `list_clients` (`ORDER BY name ASC`), `get_client`, `find_client_by_mac`, `find_client_by_name` (`COLLATE NOCASE`), `insert_client`, `update_client`, `touch_client_boot_metadata` (`COALESCE` updates + conditional `last_boot_at`), `update_client_layer`, `delete_client`.
- **`src/images.rs`**: `ImageRow`, `ImageVersionRow`, `ImageSessionRow`, `NewImageV1`, `NewImageVersion`, `NewImageSession`.
  - `get_default_image()`: lowest `id` where `active_version_id IS NOT NULL`.
  - `retire_image_version(image_id, version_id)`: enforces 4 conflict guards (`active_version_id`, referenced by `clients.layer_version_id`, used by `'open'|'committing'` session, or parent of a non-retired child version) before setting `state = 'retired'`.
  - Session lifecycle helpers: `create_image_session`, `find_open_session_for_image`, `find_open_session_for_client`, `update_image_session_state`.
- **`src/groups.rs`**: `GroupRow`, `list_groups`, `get_group`, `insert_group`, `update_group`, `delete_group` (nullifies `clients.group_id` before delete).
- **`src/leases.rs`**: `DhcpLeaseRow`, `list_leases`, `get_lease_by_mac`, `upsert_lease` (evicts any conflicting `ip` holder first so `UNIQUE(ip)` never collides), `delete_lease_by_mac`.
- **`src/events.rs`**: `EventRow`, `insert_event`, `list_events(after_id, limit)` (clamps `limit` `1..=500`; chronological order).

---

## 3. Crate: `ictd-winapi`

**Path:** `crates/ictd-winapi/` (**only crate in the workspace allowed to contain `unsafe`**)  
**Dependencies:** `thiserror`, `windows = "0.58"`.

### `src/error.rs`
`WinApiError`: `Win32 { call, code, message }`, `Acl { path, message }`, `InvalidInput { call, message }`, `Timeout { what }`, `RegistryType { name, expected, actual }`, `Command { cmd, message }`.

### Module Reference

| Module | Win32 APIs / Mechanisms | RAII Guards & Public API |
|--------|-------------------------|--------------------------|
| `src/virtdisk.rs` | `CreateVirtualDisk` (`CREATE_VIRTUAL_DISK_VERSION_2`, 512/4096 sectors), `OpenVirtualDisk` (`OPEN_VIRTUAL_DISK_VERSION_2`), `AttachVirtualDisk` (`VERSION_1`, `NO_DRIVE_LETTER` + optional `READ_ONLY`), `DetachVirtualDisk`, `GetVirtualDiskPhysicalPath` | `VirtualDiskHandle` (`Send`, `Drop` auto-detaches + closes `HANDLE`). Functions: `create_dynamic_vhdx`, `create_differencing_vhdx`, `open_vhdx`, `normalize_vhdx_log` (RW attach+detach to replay MS-VHDX log). |
| `src/disk_ioctl.rs` | `CreateFileW`, `IOCTL_DISK_SET_DISK_ATTRIBUTES` (clears `OFFLINE \| READ_ONLY`, retries clearing only `OFFLINE` on `WRITE_PROTECT`/`ACCESS_DENIED`), `IOCTL_DISK_UPDATE_PROPERTIES`, `IOCTL_STORAGE_GET_DEVICE_NUMBER`, `ReadFile` | `OwnedHandle(HANDLE)` (`Drop` closes handle); `RawDiskReader` (1 MiB buffered sector-aligned `Read` over `\\.\PhysicalDriveN`). Functions: `bring_disk_online`, `get_disk_number`. |
| `src/volume.rs` | `FindFirstVolumeW`, `FindNextVolumeW`, `FindVolumeClose`, `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` | `FindVolumeGuard(HANDLE)` (`Drop` calls `FindVolumeClose`). `find_volumes_on_disk(disk_number)` returns GUID paths matching extent `DiskNumber`. `find_windows_volume(disk_number, timeout)` polls every 150ms until `Windows\System32\config\SYSTEM` exists or times out. |
| `src/hive.rs` | `OpenProcessToken`, `LookupPrivilegeValueW`, `AdjustTokenPrivileges` (`SeBackupPrivilege`, `SeRestorePrivilege`), `RegLoadKeyW`, `RegOpenKeyExW`, `RegQueryValueExW`, `RegCreateKeyExW`, `RegSetValueExW`, `RegFlushKey`, `RegUnLoadKeyW` | `AppHive` mounts offline hive at `HKLM\ICTD_HIVE_<pid>_<seq>`; `Drop` flushes (if RW), closes key, unloads hive. Resolves `ControlSet00n` via `Select\Current`. `inject_hostname` writes `ComputerName`, `Hostname`, `NV Hostname`. `inspect_system_hive` returns `SystemHiveInfo { msiscsi_start, hiberboot_enabled }` (`iScsiPrt\Start` fallback `msiscsi\Start`). |
| `src/sparse.rs` | `DeviceIoControl(..., FSCTL_SET_SPARSE, ...)` | `set_sparse_file(&File)` marks L2 `.wb` NTFS sparse. |
| `src/adapters.rs` | `GetAdaptersAddresses(AF_INET, GAA_FLAG_INCLUDE_PREFIX, ...)` (16 KiB initial buffer, retries on overflow) | `AdapterInfo` + `list_ipv4_adapters()` (excludes loopback; extracts index, names, IPv4, prefix/subnet mask, MAC, link speed, DHCP flag, `IfOperStatusUp`). |
| `src/firewall.rs` | `netsh advfirewall firewall {add,delete,show} rule` | `add_firewall_rules(exe_path)`, `remove_firewall_rules()`, `firewall_rules_present()`. Creates `ICTDiskless UDP (DHCP/PXE/TFTP)` (`67,69,4011`) & `ICTDiskless TCP (HTTP/iSCSI)` (`8080,3260`) on `profile=private,domain`. |
| `src/security.rs` | `ConvertStringSecurityDescriptorToSecurityDescriptorW`, `GetSecurityDescriptorDacl`, `SetNamedSecurityInfoW` | `LocalSecurityDesc` (`Drop` calls `LocalFree`). `restrict_file_to_admins(path)` applies protected DACL `"D:P(A;;FA;;;SY)(A;;FA;;;BA)"` to `admin.token`. |
| `src/elevate.rs` | `GetTokenInformation(TokenElevation)`, `ShellExecuteW(..., "runas", ...)` | `is_elevated() -> bool`, `relaunch_elevated()` (quotes CLI args cleanly). |
