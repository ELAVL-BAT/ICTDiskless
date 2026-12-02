# AGENTS.md — ICTDiskless Developer & AI Agent Reference

> Always-on workspace guide for **ICTDiskless** (native Windows PXE + iPXE + iSCSI diskless boot server).  
> Before editing any subsystem, read the corresponding file in `docs/technical/` and check [MUSTREAD.md](MUSTREAD.md).

---

## 1. Mandatory Technical Documentation Index

| Document | Contents |
|----------|----------|
| [docs/technical/00-architecture-and-workspace.md](docs/technical/00-architecture-and-workspace.md) | System Mermaid diagrams, boot sequence, 15-crate DAG, toolchain (`+crt-static`), `#![forbid(unsafe_code)]`, runtime layout |
| [docs/technical/01-common-db-and-winapi.md](docs/technical/01-common-db-and-winapi.md) | `ictd-common` (`Config`, `Mac`, `ClientName`, `AppPaths`), `ictd-db` (full SQLite DDL & repos), `ictd-winapi` (all `unsafe` Win32 FFI & RAII guards) |
| [docs/technical/02-storage-and-provisioning.md](docs/technical/02-storage-and-provisioning.md) | `ictd-storage` (`BlockDevice`, MS-VHDX v1 reader/chain/writer, sparse `.wb`/`.wbj`/`.wbm`), `ictd-provision`, `tools/image-prep/ictd-prep.ps1` |
| [docs/technical/03-network-boot-and-iscsi.md](docs/technical/03-network-boot-and-iscsi.md) | `ictd-net`, `ictd-dhcp`, `ictd-tftp`, `ictd-boot` (all 7 `.ipxe` templates), `tools/ipxe/` (custom build), `ictd-iscsi` (RFC 7143, CHAP, CRC32C, SPC-4/SBC-3) |
| [docs/technical/04-core-api-server-console-agent-tooling.md](docs/technical/04-core-api-server-console-agent-tooling.md) | `ictd-core`, `ictd-api` (24 REST routes), `ictd-server`, `ictd-console` (egui + Wizard), `ictd-agent`, `installer/ictd.iss`, CI/E2E tools |
| [docs/technical/05-struggles-fixes-and-unfixed-issues.md](docs/technical/05-struggles-fixes-and-unfixed-issues.md) | Complete postmortem: build/VM/driver fixes applied & every **unfixed bug / script gap / unverified area** |
| [MUSTREAD.md](MUSTREAD.md) | Project memory, ADRs, phased status table, and chronological session log |
| [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) | Full original specification and phased acceptance criteria |

---

## 2. System Snapshot & Crate Map

- **Toolchain:** Rust stable `x86_64-pc-windows-msvc`, static CRT (`-C target-feature=+crt-static` in `.cargo/config.toml`).
- **Safety boundary:** Every crate except `ictd-winapi` enforces `#![forbid(unsafe_code)]`. All Win32 calls live in `crates/ictd-winapi/` behind RAII guards (`VirtualDiskHandle`, `AppHive`, `OwnedHandle`, `FindVolumeGuard`, `LocalSecurityDesc`).
- **Binaries:** `ictd-server.exe` (Windows Service / CLI + network stack), `ictd-console.exe` (`eframe`/`egui` GUI over localhost REST), `ictd-agent.exe` (`ICTDisklessAgent` client telemetry/power service).
- **15-crate DAG (no cycles):**
  - Base: `ictd-common`, `ictd-winapi`
  - Foundation: `ictd-db`, `ictd-net`, `ictd-storage`, `ictd-provision`
  - Protocols: `ictd-dhcp` (`:67`/`:4011` UDP), `ictd-tftp` (`:69` UDP), `ictd-iscsi` (`:3260` TCP)
  - Orchestration & APIs: `ictd-core` -> `ictd-boot` (`:8080` HTTP) + `ictd-api` (`127.0.0.1:9180` HTTP + Bearer token)
  - Apps: `ictd-server`, `ictd-console`, `ictd-agent`
- **Three-layer virtual disk stack (`BlockDevice`):**
  - `L0` (`D:\ICTDiskless\images\<slug>\vNNN.vhdx`): Read-only, immutable VHDX v1 chain (`VhdxChain`).
  - `L1` (`D:\ICTDiskless\clients\<id:04>\layer-<slug>-v<ver:03>.vhdx`): Per-client differencing VHDX created via `virtdisk.dll` holding injected offline hostname (`Select\Current -> ControlSet00n`) and `C:\ProgramData\ICTDiskless\client.json`.
  - `L2` (`D:\ICTDiskless\clients\<id:04>\writeback.wb` + `.wbj` + `.wbm`): NTFS sparse 4 KiB-cluster overlay (`ICTDWB01`); wiped on `/boot.ipxe` in `restore` mode, kept in `persistent` mode, or exported into new VHDX versions on `edit`/`install` session commit (`create_differencing` / `create_dynamic`).

---

## 3. Non-Negotiable Invariants

1. **Never mutate sealed L0 (`vNNN.vhdx`):** Open read-only with `FILE_SHARE_READ`; modifying a parent breaks child `DataWriteGuid` linkage.
2. **Release file handles before disk mutations:** Always close sessions and call `SessionRegistry::unregister_client_targets(client_id)` before resetting L2, reprovisioning L1, or deleting a client (prevents Windows `os error 32`).
3. **Never mount an in-use VHDX:** `virtdisk.dll` attach/detach runs strictly inside the single-threaded `ProvisionQueue` when no live iSCSI session exists, using RAII detach on `Drop`.
4. **Offline hive resolution:** Offline `SYSTEM` hives lack `CurrentControlSet`; always resolve `ControlSet{Select\Current:03}` via `RegLoadKeyW`.
5. **Sanitize all iPXE inputs:** `ClientName` (1–15 ASCII `[A-Z0-9-]`, stored uppercase); script interpolation passes through `sanitize_ipxe_text`.
6. **Admin API stays `127.0.0.1`-only** with constant-time Bearer `admin.token` verification.
7. **Bind DHCP sockets to `(bind_ip, 67/4011)`** with `SO_REUSEADDR` + `SO_BROADCAST` (coexists with Windows `SharedAccess` ICS on `192.168.137.1:67`). Never assign IPs or answer non-PXE packets in ProxyDHCP mode.
8. **UEFI iPXE handoff:** ProxyDHCP (`crates/ictd-dhcp/src/proxy.rs`) serves `ipxe.efi` (not `snponly.efi`), and `boot.ipxe` / `install.ipxe` set `set keep-san 1` before `sanboot`/`sanhook`.
9. **No lock across `.await`:** Run synchronous disk/WinAPI I/O inside `tokio::task::spawn_blocking`.

---

## 4. Build, Check & Disk Commands

```powershell
# Format, clippy (-D warnings), and workspace unit tests
.\tools\dev\ci.ps1

# Release binaries -> target\release\{ictd-server,ictd-console,ictd-agent}.exe
cargo build --release

# Elevated WinAPI / VHDX equivalence tests (Administrator shell)
cargo test --workspace -- --ignored

# Server diagnostics & console mode (Administrator shell)
.\target\release\ictd-server.exe check
.\target\release\ictd-server.exe run

# Hash a VHDX chain (Geometry, Firmware, DataWriteGuid, SHA-256)
.\target\release\ictd-server.exe dev hash-disk "<path.vhdx>"

# Rebuild iPXE binaries (WSL 1/2 Ubuntu; pinned commit in tools/ipxe/IPXE_COMMIT)
bash tools/ipxe/build.sh
```

---

## 5. Known Unfixed Issues & Host Quirks (Verify Before Shipping)

See [docs/technical/05-struggles-fixes-and-unfixed-issues.md](docs/technical/05-struggles-fixes-and-unfixed-issues.md) for full root causes and code locations:

1. **Full DHCP mode still uses `snponly.efi`:** `crates/ictd-dhcp/src/full.rs:142` calls `select_boot_file(..., false)` (serving `snponly.efi`), whereas `crates/ictd-dhcp/src/proxy.rs:30,58` pass `true` (`ipxe.efi`).
2. **Verbose per-I/O SCSI `INFO` logs:** `crates/ictd-iscsi/src/connection.rs:617-632`, `802-809`, `968-974`, and `347` log `INFO` on every write/R2T/sync/non-read SCSI op and every 500th read (~20k+ log lines per boot). Downgrade to `debug!` before boot-storm testing.
3. **`tools/image-prep/ictd-prep.ps1` gaps:** Does not set `BootFlags = 1` on `Services\iScsiPrt` or the active NIC driver, does not set `*PhysicalMediaType = 14` or disable NIC/VirtIO offloads (`*NdisPoll`, `*RSS`, `*RscIPv4`), and leaves `pagefile.sys` until a reboot occurs before capture.
4. **No built-in UI/API VHDX flatten/export:** Neither `qemu-img` nor `VBoxManage` opens differencing VHDX chains; flatten manually with elevated Windows `diskpart` (`create vdisk file="..." source="..." type=expandable`) and verify with `ictd-server.exe dev hash-disk`.
5. **Hardcoded firewall ports & unverified targets:** `crates/ictd-winapi/src/firewall.rs` hardcodes `8080,3260`; `Mount-VHD`/`Convert-VHD` are absent on hosts without Hyper-V (use `Mount-DiskImage`/`diskpart`); `MSI` extraction of `virtio-win` via `msiexec /a` overwrites Win10 `netkvm.sys` with Win11 (must extract `FILE_netkvm_w10_amd64.*` from `cab1.cab`); Legacy BIOS Windows boot, real `172.30.x.x` physical lab hardware (`P0.3/P0.4/P0.7`), and 25-PC boot storms (`P9.2`) remain untested.
