# ICTDiskless — Architecture & Workspace Reference

> **Purpose:** Complete architectural, build-system, dependency-DAG, and runtime-layout reference for the `ICTDiskless` Rust workspace.

---

## 1. System Architecture

**ICTDiskless** is a native Windows PXE + iPXE + iSCSI diskless boot system for computer labs. One Windows host (`ictd-server.exe`) serves an immutable master Windows `.vhdx` image (`L0`) plus per-client hostname layers (`L1`) and sparse writeback overlays (`L2`) over iSCSI to diskless lab PCs.

### End-to-End Boot & Management Architecture

```mermaid
flowchart LR
    PC["Lab PC Firmware (PXE)"] -->|"UDP :67 / :4011"| DHCP
    PC -->|"UDP :69 (ipxe.efi / snponly.efi / undionly.kpxe)"| TFTP
    IPXE["iPXE on Lab PC"] -->|"TCP :8080 GET /boot.ipxe /register.ipxe /wait.ipxe"| BOOT
    IPXE -->|"TCP :3260 iSCSI sanboot / sanhook (iBFT)"| ISCSI
    WIN["Windows on Lab PC (iScsiPrt + NIC)"] -->|"TCP :3260 iSCSI Re-Login"| ISCSI
    AGENT["ictd-agent.exe (ICTDisklessAgent)"] -->|"TCP :8080 POST /agent/v1/heartbeat"| BOOT

    subgraph Server["ictd-server.exe (Windows Service / Console)"]
        DHCP["ictd-dhcp (ProxyDHCP / Full DHCP)"]
        TFTP["ictd-tftp (Read-Only TFTP Cache)"]
        BOOT["ictd-boot (axum HTTP Boot API)"] --> CM["ictd-core (ClientManager + ImageManager + SQLite)"]
        CM --> PROV["ictd-provision (Serialized L1 VHDX + RegLoadKeyW)"]
        ISCSI["ictd-iscsi (RFC 7143 + SPC-4/SBC-3)"] --> L2["L2 Overlay (.wb + .wbj + .wbm, RW)"]
        L2 --> L1["L1 Client Layer VHDX (Hostname + client.json)"]
        L1 --> L0["L0 Image Chain vNNN.vhdx (Shared, RO)"]
        API["ictd-api (127.0.0.1:9180 Bearer Auth)"] --> CM
    end

    GUI["ictd-console.exe (eframe / egui)"] -->|"HTTP 127.0.0.1:9180"| API
```

### Boot Sequence (Unknown PC → First Diskless Windows Boot)

```mermaid
sequenceDiagram
    autonumber
    participant PC as Lab PC (PXE / iPXE / Windows)
    participant DHCP as ictd-dhcp (:67/:4011)
    participant TFTP as ictd-tftp (:69)
    participant HTTP as ictd-boot (:8080)
    participant CORE as ictd-core + ictd-provision
    participant ISCSI as ictd-iscsi (:3260)

    PC->>DHCP: DHCPDISCOVER (Opt 60 PXEClient, Opt 93 Arch)
    DHCP-->>PC: ProxyDHCPOFFER / DHCPOFFER (ipxe.efi or undionly.kpxe)
    PC->>TFTP: TFTP RRQ (blksize/tsize/windowsize)
    TFTP-->>PC: ipxe.efi / undionly.kpxe
    PC->>DHCP: iPXE DHCPDISCOVER (Opt 175 HTTP+iSCSI / Opt 77 iPXE)
    DHCP-->>PC: Bootfile = http://<bind_ip>:8080/boot.ipxe
    PC->>HTTP: GET /boot.ipxe?mac=...&platform=efi&...
    alt Unknown MAC (RegistrationMode::Prompt)
        HTTP-->>PC: register.ipxe (read pcname)
        PC->>HTTP: GET /register.ipxe?mac=...&name=LAB1-PC01
        HTTP->>CORE: register_client + enqueue L1 provision
    end
    CORE->>CORE: virtdisk differencing L1 + RegLoadKeyW hostname + client.json
    loop Poll every 2s while provisioning
        PC->>HTTP: GET /wait.ipxe?mac=...
        HTTP-->>PC: wait.ipxe or boot.ipxe (when Ready)
    end
    PC->>HTTP: GET /wait.ipxe -> Ready
    HTTP-->>PC: boot.ipxe (set keep-san 1 + sanboot iscsi:<bind_ip>::3260:0:<iqn>)
    PC->>ISCSI: iSCSI Login (booting_firmware) -> reads EFI/bootmgr/kernel
    PC->>ISCSI: Windows ExitBootServices -> kernel iScsiPrt Login (session reinstatement, booting_windows)
    PC->>HTTP: POST /agent/v1/heartbeat (15s interval -> Online)
```

---

## 2. Workspace & Build Configuration

| File | Setting / Contents |
|------|--------------------|
| [rust-toolchain.toml](../../rust-toolchain.toml) | `channel = "stable"`, components `["rustfmt", "clippy"]`, target `x86_64-pc-windows-msvc` |
| [.cargo/config.toml](../../.cargo/config.toml) | `[target.x86_64-pc-windows-msvc] rustflags = ["-C", "target-feature=+crt-static"]` (static CRT per ADR-001) |
| [Cargo.toml](../../Cargo.toml) | `resolver = "2"`, `version = "0.1.0"`, `edition = "2021"`, `license = "MIT"`, 15 member crates |

### Safety & Crate Boundary Policy
- Every crate **except `ictd-winapi`** sets `#![forbid(unsafe_code)]` at its crate root (`src/lib.rs` or `src/main.rs`).
- All `unsafe` Win32 FFI (`virtdisk.dll`, `advapi32.dll`, `iphlpapi.dll`, `kernel32.dll`, `shell32.dll`, `DeviceIoControl`) is confined to [crates/ictd-winapi](../../crates/ictd-winapi/src/lib.rs) behind RAII handle types.

### Build & Test Commands

```powershell
# Format check + clippy (-D warnings) + workspace unit tests
.\tools\dev\ci.ps1

# Build all release binaries (ictd-server.exe, ictd-console.exe, ictd-agent.exe)
cargo build --release

# Run elevated hardware/WinAPI tests (requires Administrator)
cargo test --workspace -- --ignored

# Server diagnostics & console run
.\target\release\ictd-server.exe check
.\target\release\ictd-server.exe run
```

---

## 3. Crate Map & Dependency DAG

There are **zero dependency cycles** across the 15 workspace crates:

| Crate | Kind | Role | Direct Workspace Dependencies |
|-------|------|------|-------------------------------|
| `ictd-common` | lib | Shared types, TOML `Config`, `Mac`, `ClientName`, IQN, `AppPaths`, `tracing` | — |
| `ictd-winapi` | lib | Sole crate allowing `unsafe`; RAII wrappers for VHDX, hives, volumes, NICs, firewall, ACLs, UAC | — |
| `ictd-db` | lib | SQLite WAL DB (`rusqlite` bundled), schema migration, CRUD repositories | `ictd-common` |
| `ictd-net` | lib | Interface discovery, lab adapter heuristic ranking, UDP DHCP/unicast binding | `ictd-common`, `ictd-winapi` |
| `ictd-storage` | lib | `BlockDevice` trait, MS-VHDX v1 reader/chain/writer, `.wb`/`.wbj`/`.wbm` writeback overlay | `ictd-common`, `ictd-winapi` |
| `ictd-provision` | lib | L1 differencing creation, offline registry hostname inject, image validation, serialized worker queue | `ictd-common`, `ictd-winapi` |
| `ictd-dhcp` | lib | RFC 2131/2132/4578 DHCP + ProxyDHCP (`:67` + `:4011`), PXE/iPXE classification, lease pool | `ictd-common`, `ictd-db`, `ictd-net` |
| `ictd-tftp` | lib | RFC 1350/2347/7440 read-only TFTP server (`:69`) with in-memory asset cache & windowing | `ictd-common`, `ictd-net` |
| `ictd-iscsi` | lib | RFC 7143 iSCSI target (`:3260`), MD5 CHAP, CRC32C digests, SendTargets, SPC-4/SBC-3 SCSI | `ictd-common`, `ictd-storage` |
| `ictd-core` | lib | `ClientManager`, `ImageManager`, `SessionRegistry`, `JobManager`, Wake-on-LAN | `ictd-common`, `ictd-db`, `ictd-storage`, `ictd-iscsi`, `ictd-provision`, `ictd-winapi` |
| `ictd-boot` | lib | Axum HTTP Boot API (`:8080`), 7 iPXE templates, registration rate limiter, agent heartbeat route | `ictd-common`, `ictd-core`, `ictd-db` |
| `ictd-api` | lib | Localhost Admin REST API (`127.0.0.1:9180`), Bearer auth middleware, JSON DTOs | `ictd-common`, `ictd-core`, `ictd-net` |
| `ictd-server` | bin | `ictd-server.exe` CLI (`run`, `check`, `service`, `install-service`, `firewall`, `dev`), Windows Service | `common`, `db`, `net`, `dhcp`, `tftp`, `boot`, `storage`, `iscsi`, `core`, `api`, `winapi` |
| `ictd-console` | bin | `ictd-console.exe` native `eframe`/`egui` desktop Admin GUI + Setup Wizard | `ictd-common`, `ictd-api`, `ictd-winapi` |
| `ictd-agent` | bin | `ictd-agent.exe` client Windows Service (`ICTDisklessAgent`): 15s heartbeat + power/message exec | `ictd-common` |

---

## 4. Runtime Filesystem Layout (`AppPaths`)

Defined in `crates/ictd-common/src/paths.rs`:

```text
C:\ProgramData\ICTDiskless\          # DEFAULT_CONFIG_DIR (override: --config-dir or ICTD_CONFIG_DIR)
├── config.toml                      # Server/DHCP/TFTP/iSCSI/Storage/Clients TOML config
└── admin.token                      # 64-char hex Bearer token, ACL-protected (SYSTEM + Administrators only)

D:\ICTDiskless\                      # DEFAULT_DATA_DIR (config.server.data_dir)
├── db\
│   ├── ictd.sqlite3                 # SQLite WAL database
│   ├── ictd.sqlite3-wal
│   └── ictd.sqlite3-shm
├── images\
│   └── <slug>\
│       ├── v001.vhdx                # Sealed ReadOnly base master image (L0)
│       ├── v002.vhdx                # Sealed ReadOnly differencing child of v001 (L0)
│       └── session\
│           ├── edit.wb / edit.wbj / edit.wbm       # Edit ("super client") overlay
│           └── install.wb / install.wbj / ...      # Blank Install overlay
├── clients\
│   └── <client_id:04>\              # e.g. 0001\
│       ├── layer-<slug>-v<ver:03>.vhdx             # Client L1 differencing VHDX (hostname + client.json)
│       ├── writeback.wb             # Client L2 NTFS sparse writeback payload
│       ├── writeback.wbj            # Append-only 12B cluster journal
│       └── writeback.wbm            # CRC32C cluster bitmap checkpoint
├── tftp\                            # Synced on server startup from assets\ipxe\
│   ├── undionly.kpxe
│   ├── snponly.efi
│   └── ipxe.efi
├── logs\                            # Daily rolling tracing logs (prefix: ictd-server.log)
└── tmp\
```

On booted diskless clients (`ictd-provision` + `ictd-prep.ps1`):
- `C:\Program Files\ICTDiskless\ictd-agent.exe` (`ICTDisklessAgent` Windows Service)
- `C:\ProgramData\ICTDiskless\client.json` (offline-injected identity; absent on clean master images so `ictd-agent` idles in Edit Mode)
- `C:\ProgramData\ICTDiskless\logs\ictd-agent.log`

---

## 5. Non-Negotiable Architectural Invariants

1. **L0 (`vNNN.vhdx`) is immutable while serving:** opened read-only with `FILE_SHARE_READ`; changes create a new version via `ImageManager::start_commit_session_job`.
2. **Host never mounts an in-use VHDX:** L1 attachment via `virtdisk.dll` runs exclusively inside the serialized `ProvisionQueue` worker when the client has no live iSCSI session, and detaches via RAII `VirtualDiskHandle::Drop`.
3. **Targets unregistered before file mutation:** `SessionRegistry::unregister_client_targets(client_id)` drops open `OverlayDevice` / `VhdxDevice` Windows handles prior to `OverlayDevice::reset_files`, re-provisioning, or client deletion (prevents Windows `os error 32`).
4. **Offline hostname injection:** `RegLoadKeyW` loads `Windows\System32\config\SYSTEM`, resolves `Select\Current` -> `ControlSet00n` (no `CurrentControlSet` exists offline), and writes `ComputerName`, `Hostname`, `NV Hostname`.
5. **All iPXE interpolation sanitized:** `ClientName` enforces `1..=15` `[A-Z0-9-]`; template variables pass through `sanitize_ipxe_text`.
6. **Admin API localhost-only:** `ictd-api` always binds `127.0.0.1:<admin_api_port>` with Bearer token validation.
7. **ProxyDHCP coexistence:** ProxyDHCP binds `(bind_ip, 67)` and `(bind_ip, 4011)` with `SO_REUSEADDR` + `SO_BROADCAST`, sets `yiaddr = 0.0.0.0`, and replies only to PXE/iPXE packets.
8. **UEFI x64 ProxyDHCP uses `ipxe.efi` + `set keep-san 1`:** Avoids VirtualBox/NIC SNP bugs and ensures valid ACPI iBFT handoff into Windows `iScsiPrt`.
9. **No lock across `.await`; blocking disk I/O offloaded to `spawn_blocking`.**

---

## 6. Technical Documentation Index

| Document | Scope |
|----------|-------|
| [01-common-db-and-winapi.md](01-common-db-and-winapi.md) | `ictd-common`, `ictd-db` (SQLite DDL & repos), `ictd-winapi` (all `unsafe` Win32 FFI & RAII guards) |
| [02-storage-and-provisioning.md](02-storage-and-provisioning.md) | `ictd-storage` (`BlockDevice`, MS-VHDX v1 reader/writer, `.wb`/`.wbj`/`.wbm`), `ictd-provision`, `tools/image-prep/ictd-prep.ps1` |
| [03-network-boot-and-iscsi.md](03-network-boot-and-iscsi.md) | `ictd-net`, `ictd-dhcp`, `ictd-tftp`, `ictd-boot` (+ `.ipxe` templates), `tools/ipxe/`, `ictd-iscsi` (PDUs, CHAP, SCSI) |
| [04-core-api-server-console-agent-tooling.md](04-core-api-server-console-agent-tooling.md) | `ictd-core`, `ictd-api` (all 24 endpoints), `ictd-server`, `ictd-console` (GUI + wizard), `ictd-agent`, `installer/ictd.iss`, CI & E2E scripts |
| [05-struggles-fixes-and-unfixed-issues.md](05-struggles-fixes-and-unfixed-issues.md) | Complete log of issues faced & fixes applied during build/PXE bring-up, plus all unfixed issues & tech debt |
