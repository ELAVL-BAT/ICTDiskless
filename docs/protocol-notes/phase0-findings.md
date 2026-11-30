# Phase 0 Findings — Toolchain & Windows Socket Behavior

## P0.1 Toolchain Verification
- **Rust:** `rustc 1.100.0` (`stable-x86_64-pc-windows-msvc`), `cargo 1.100.0`, `rustfmt`, `clippy`
- **C/C++ Build Tools:** Visual Studio 2022 Build Tools (`17.14.45`) with `Microsoft.VisualStudio.Workload.VCTools`
- **Git:** `2.56.1.windows.1`
- **Static CRT (`+crt-static`):** Enabled in `.cargo/config.toml` per ADR-001.

## P0.6 Windows DHCP Socket Binding Strategy
- **Observation on host dev PC:** Windows Internet Connection Sharing (`SharedAccess`) is running and bound to `192.168.137.1:67`.
- **Strategy:** Instead of binding DHCP/ProxyDHCP to `0.0.0.0:67` (which conflicts with `SharedAccess` or risks broadcast egress on the wrong NIC in multi-homed servers), `ictd-net::bind_dhcp_socket` binds directly to the selected lab interface IP `(bind_ip, 67)` and `(bind_ip, 4011)` with `SO_REUSEADDR = true` and `SO_BROADCAST = true`.
- **Verification:** Verified empirically in live smoke test on `172.30.1.18`:
  - `ictd-server.exe check` reported `[OK]` for `DHCP (:67)`, `ProxyDHCP BINL (:4011)`, `TFTP (:69)`, `HTTP Boot (8080)`, and `Admin API (127.0.0.1:9180)`.
  - `ictd-server.exe run` bound `172.30.1.18:67,4011 (proxy)` and reported `running` in `/api/v1/status` while `SharedAccess` remained running on `192.168.137.1:67`.
  - Note: `GetAdaptersAddresses` returns `u64::MAX` for `TransmitLinkSpeed` on down/virtual adapters; `ictd-net` treats `u64::MAX` as `"unknown"`.

## P0.2 Custom iPXE Build & TFTP Delivery Verification
- **Environment:** WSL 1 (`Ubuntu` Version 1, `Linux 4.4.0-26100-Microsoft`, `gcc 15.2.0`), chosen via `wsl --set-default-version 1` because CPU `VirtualizationFirmwareEnabled` is `False` in BIOS.
- **Pinned iPXE commit:** `21f9cda4d5fdaa3ccb211bdc1e19ecad391fd6af` (`[realtek] Fix RX after Linux warm reboot on RTL8168G+`), recorded in `tools/ipxe/IPXE_COMMIT` and `assets/ipxe/SOURCE.txt` (`built 2026-11-27T09:40:44Z`).
- **Built binaries in `assets/ipxe/`:**
  - `undionly.kpxe`: 85,805 bytes — SHA-256 `4E4405459643D567B0B37F824C24C62A57396B3E69B2D73223D0BFC518166DC5`
  - `snponly.efi`: 308,224 bytes (`MZ` `0x4D5A` header) — SHA-256 `871CD23405C8483DA67F41728BCB90107AF2A1A0B0FE989BBE9793A80EFB09C9`
  - `ipxe.efi`: 1,171,456 bytes (`MZ` `0x4D5A` header) — SHA-256 `1C5D8F8FF2EA74AAC69572024FF5C8EBD2D9CF44430D5BA24F2442F1F87C0F67`
- **Live TFTP sync & transfer verification:** Started `target\release\ictd-server.exe run` with a temporary `--config-dir` on `172.30.1.18`; `ictd-tftp::sync_tftp_assets` copied all 3 binaries into `<data_dir>\tftp\`, and real UDP TFTP RRQ transfers (`octet`, `blksize=1468`) to `172.30.1.18:69` matched every file's byte length and SHA-256 identically.

## Remaining Phase 0 Hardware Spikes
- **P0.5 (`virtdisk.dll` + MS-VHDX Validation):** Verified with elevated `cargo test --workspace -- --ignored`:
  - `create_dynamic_vhdx` + `create_differencing_vhdx` + attach/detach keeps the parent SHA-256 immutable.
  - `VhdxChain::open` matches raw `\\.\PhysicalDriveN` SHA-256 bit-for-bit for both dynamic and differencing VHDX chains.
  - Real Windows `virtdisk.dll` uses Parent Locator Metadata GUID `A8D35F2D-B30B-454D-ABF7-D3D84834AB0C` (corrected in `ictd-storage` and `IMPLEMENTATION_PLAN.md` §9.6.2).
- **P0.3 / P0.4 / P0.7:** Validate Windows iSCSI boot on a real `172.30.x.x` lab PC using the compiled iPXE binaries.
