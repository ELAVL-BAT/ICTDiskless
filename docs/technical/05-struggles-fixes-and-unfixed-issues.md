# ICTDiskless — Struggles, Fixes, and Unfixed Issues

> **Purpose:** Honest engineering postmortem of every hurdle encountered while building and bringing up ICTDiskless (including full PXE + iPXE + iSCSI Windows 10 VM bring-up, `ICTExam 1.0.9` Edit Session commit, and standalone VHDX flattening), what fixed each issue, and every known **unfixed bug, script gap, or unverified area** that still remains.

---

## Part A — Struggles & Issues Encountered (Fixed)

### 1. WSL 2 Unavailable (`VirtualizationFirmwareEnabled = False`) for Building iPXE
- **Struggle:** Nested/hardware virtualization (`VirtualizationFirmwareEnabled`) is disabled in BIOS on the dev host, preventing WSL 2 from starting during `P0.2` iPXE compilation. Also, upstream iPXE had GCC compatibility considerations on newer Linux toolchains.
- **Fix:** Switched WSL Ubuntu to **WSL 1** (`wsl --set-default-version 1`, Ubuntu with `gcc 15.2.0`), pinned upstream iPXE commit `21f9cda4d5fdaa3ccb211bdc1e19ecad391fd6af` in [tools/ipxe/IPXE_COMMIT](../../tools/ipxe/IPXE_COMMIT), and built `undionly.kpxe`, `snponly.efi`, and `ipxe.efi` via [tools/ipxe/build.sh](../../tools/ipxe/build.sh), recording [assets/ipxe/SOURCE.txt](../../assets/ipxe/SOURCE.txt). Verified live UDP TFTP (`blksize=1468`) byte-for-byte delivery.

### 2. Windows `SharedAccess` (ICS) Occupying UDP Port 67
- **Struggle:** Windows Internet Connection Sharing (`SharedAccess`) held `192.168.137.1:67`, which would fail a naive `0.0.0.0:67` DHCP bind.
- **Fix:** `ictd-net::bind_dhcp_socket` (`crates/ictd-net/src/udp.rs`) sets `SO_REUSEADDR = true` and `SO_BROADCAST = true` and binds specifically to the selected lab interface IP `(bind_ip, 67)` and `(bind_ip, 4011)`, coexisting cleanly with `SharedAccess`.

### 3. `GetAdaptersAddresses` Returning `u64::MAX` Link Speed
- **Struggle:** On down or virtual Windows adapters, `IP_ADAPTER_ADDRESSES_LH.TransmitLinkSpeed` returns `u64::MAX` instead of `0`.
- **Fix:** `ictd_net::interfaces::format_speed` treats `0` and `u64::MAX` cleanly without misformatting huge bogus Gbps numbers.

### 4. MS-VHDX Parent Locator Metadata GUID Typo vs Real Windows `virtdisk.dll`
- **Struggle:** Early implementation referenced a different GUID for the VHDX `ParentLocator` metadata item. When tested against real `virtdisk.dll` differencing disks on Windows, parsing failed.
- **Fix:** Corrected `META_PARENT_LOCATOR` in [crates/ictd-storage/src/vhdx/guid.rs](../../crates/ictd-storage/src/vhdx/guid.rs) and `IMPLEMENTATION_PLAN.md` §9.6.2 to `A8D35F2D-B30B-454D-ABF7-D3D84834AB0C` and verified bit-for-bit SHA-256 equivalence against attached `\\.\PhysicalDriveN` via `vhdx_chain_matches_virtdisk_raw_physical_drive_sha256` (`crates/ictd-server/tests/vhdx_virtdisk_equivalence.rs`).

### 5. VirtualBox 7.2 NEM `82540EM` NIC RX Stall & Silent Secure Boot Re-enable
- **Struggle:** Under VirtualBox 7.2 (Windows NEM / no VT-x), the emulated `82540EM` e1000 NIC suffered RX drops/stalls under iSCSI I/O load. Additionally, some `VBoxManage modifyvm` calls silently reset UEFI Secure Boot back ON, blocking unsigned `ipxe.efi`.
- **Fix:** Configured the diskless VM (`testpxe`) with `nictype1=virtio`, `firmware=EFI`, `SecureBoot=off`, and always verified `SecureBoot="off"` via `showvminfo --machinereadable`.

### 6. UEFI `snponly.efi` Failure & Missing iBFT Persistence Across Windows Handover
- **Struggle:** Booting UEFI x64 with `snponly.efi` proved unreliable under VirtualBox/SNP firmware stacks, and iSCSI handoff needed `keep-san` explicitly enabled so iPXE preserves the ACPI iBFT for Windows `iScsiPrt`.
- **Fix:**
  - Updated `crates/ictd-dhcp/src/proxy.rs` (lines 30 & 58) to pass `use_ipxe_efi_fallback = true` so ProxyDHCP serves **`ipxe.efi`** (native PCI NIC drivers + SNP fallback) for UEFI x64.
  - Added **`set keep-san 1`** before `sanboot` in [crates/ictd-boot/src/templates/boot.ipxe](../../crates/ictd-boot/src/templates/boot.ipxe) (line 5; matching `install.ipxe` line 5).

### 7. Windows `os error 32` (Sharing Violation) When Switching Client Images Live
- **Struggle:** Reassigning a client to a new image or resetting writeback while `ictd-server.exe` stayed running triggered Windows sharing violations (`os error 32`), because `SessionRegistry::targets` still held `Arc<dyn BlockDevice>` keeping `OverlayDevice` and `VhdxDevice` file handles open even after the client disconnected. Also `update_client` left stale `active_image_name`/`active_version` in runtime state, and `ProvisionError::Io` omitted `{path}` in its error display string.
- **Fix:**
  - Added `SessionRegistry::unregister_client_targets(client_id)` in [crates/ictd-core/src/sessions.rs](../../crates/ictd-core/src/sessions.rs) + unit test `unregister_client_targets_drops_only_client_device_handles`.
  - Wired `unregister_client_targets` into `prepare_boot` (`!from_wait_poll`), `enqueue_provision_job`, `reset_writeback`, and `delete_client` in [crates/ictd-core/src/client_manager.rs](../../crates/ictd-core/src/client_manager.rs), cleared stale runtime image fields in `update_client`, and fixed `ProvisionError::Io` format string in [crates/ictd-provision/src/lib.rs](../../crates/ictd-provision/src/lib.rs).

### 8. Stripped Tiny10 1809 Missing `MSiSCSI` (`0x7B INACCESSIBLE_BOOT_DEVICE`)
- **Struggle:** Attempts to boot a stripped Tiny10 1809 `.vhdx` diskless over UEFI iSCSI repeatedly hit Windows BSOD `0x7B` because the stripped OS build lacked `Services\MSiSCSI` and full iSCSI boot components.
- **Fix:** Switched to unstripped **Windows 10 Enterprise LTSC 21H2 (`10.0.19044.1288`)** (`win10.vhdx`), converted MBR -> GPT via `mbr2gpt`, and pre-installed `ictd-agent.exe`.

### 9. Wrong VirtIO `netkvm.sys` Version from `msiexec /a` (`0xc0000098` / Missing `NdisRegisterPoll`)
- **Struggle:** Extracting `virtio-win-gt-x64.msi` via `msiexec /a` overwrote the Windows 10 `netkvm.sys` with the Windows 11 `netkvm.sys`, which imports `NdisRegisterPoll` (absent in Windows 10 21H2), causing Windows Boot Manager status `0xc0000098`.
- **Fix:** Extracted the exact WHQL Windows 10 x64 driver `FILE_netkvm_w10_amd64.{sys,inf,cat}` (`netkvm.sys` = `195,224` bytes) from `cab1.cab`, bound it locally in PnP, and configured `Services\netkvm` (`Start=0`, `BootFlags=1`, `ImagePath=\SystemRoot\System32\drivers\netkvm.sys`) plus `Services\iScsiPrt` (`Start=0`, `BootFlags=1`), `HiberbootEnabled=0`, `PnPCapabilities=24`, `*PhysicalMediaType=14`, and disabled `*NdisPoll`/`*RSS`/`*RscIPv4`/checksum offloads. Booted 100% diskless (`EFI`, `virtio`, `SATA-0-0=none`) to the Windows 10 desktop (`status: "online"`).

### 10. Hyper-V Cmdlets Absent & UAC on NSIS Installer Inside Edit Session
- **Struggle:** `Mount-VHD` / `Convert-VHD` are not installed on the host OS (no Hyper-V PowerShell module). Installing `ICTExam-Setup-1.0.9.exe /S` inside Edit Session #1 initially blocked on UAC (`requireAdministrator` manifest).
- **Fix:** Used built-in `Mount-DiskImage` / `Dismount-DiskImage` for host inspection, approved UAC for `ICTExam-Setup-1.0.9.exe /S` during Edit Session #1, cleanly committed to `D:\ICTDiskless\images\win10virtio\v002.vhdx`, and verified `v002` booting 100% diskless in Restore Mode with `ICTExam` on the desktop.

### 11. Flattening Differencing VHDX Chains Unsupported by `qemu-img` and `VBoxManage`
- **Struggle:** Attempting to flatten `v002.vhdx` -> `v001.vhdx` into a single standalone `.vhdx` via `wsl qemu-img convert` failed (`Operation not supported`) and `VBoxManage showmediuminfo` failed (`VERR_NOT_SUPPORTED` for differencing VHDX).
- **Fix:** Used Windows native `diskpart`:
  `create vdisk file="...\win10-ltsc-uefi-ictexam-standalone.vhdx" source="D:\ICTDiskless\images\win10virtio\v002.vhdx" type=expandable`
  Verified `Is Child: No` (`10.8 GiB` / `11,614,027,776` bytes), **identical full-disk SHA-256** (`1da3b1edbb77ad97a3a4c55cc0288869a9eec1909d5eb39c6e47528f5ab3535e`) via `ictd-server.exe dev hash-disk`, and **re-imported & booted the standalone `.vhdx` 100% diskless on `testpxe`** to the Windows 10 desktop (`ICTExam` + `ictd-agent` `online`) while leaving `v001.vhdx` and `v002.vhdx` untouched.

---

## Part B — Unfixed Issues, Script Gaps & Remaining Technical Debt

> **Important for future sessions:** None of the items below have been fixed in source yet. Check these before assuming production readiness.

### 1. Full DHCP Mode Still Serves `snponly.efi` Instead of `ipxe.efi` (Unfixed in Code)
- **Location:** `crates/ictd-dhcp/src/full.rs:142` (`select_boot_file(&class, self.bind_ip, self.http_boot_port, false)`) and unit test `crates/ictd-dhcp/src/pxe.rs:168`.
- **Impact:** ProxyDHCP (`crates/ictd-dhcp/src/proxy.rs:30,58`) was switched to pass `true` (`ipxe.efi`) after encountering UEFI SNP failures, **but Full DHCP mode still passes `false` (`snponly.efi`)**. Switching a lab from `dhcp.mode = "proxy"` to `"full"` will hit the older `snponly.efi` path unless `full.rs:142` is aligned with `proxy.rs` (or exposed as a config option).

### 2. Verbose Per-Command SCSI `INFO` Logging in `ictd-iscsi` (Unfixed in Code)
- **Location:** `crates/ictd-iscsi/src/connection.rs` — specifically lines **617–632** (`"SCSI command"`, logged at `INFO` for `cmd_count <= 40`, every non-read op such as every `Write10`/`SynchronizeCache10`, and every 500th read), lines **802–809** (`"iSCSI sending R2T for Write"`), lines **968–974** (`"iSCSI Write Data-Out completed"`), and line **347** (`"sending iSCSI NOP-In ping"`).
- **Impact:** A single client boot emits **20,000+ `INFO` log lines** to both stdout and `D:\ICTDiskless\logs\ictd-server.log.*`, adding unnecessary formatting/appender overhead during 25-PC boot storms and bloating log files.
- **Fix needed:** Downgrade per-I/O SCSI/R2T/Write/NOP-In logs to `tracing::debug!` or `tracing::trace!`, then run `.\tools\dev\ci.ps1`.

### 3. `tools/image-prep/ictd-prep.ps1` Missing Critical Kernel/NIC Registry Tweaks (Unfixed in Script)
- **Location:** `tools/image-prep/ictd-prep.ps1` (Steps 5, 6, 11, lines 117–180 & 231–273).
- **Gaps:**
  1. Sets `Start = 0` on `Services\iScsiPrt` and the active NIC service, but does **not** set `BootFlags = 1` (`REG_DWORD`) on `iScsiPrt` or the NIC service.
  2. Does **not** set `*PhysicalMediaType = 14` or disable NIC offloads (`*NdisPoll`, `*RSS`, `*RscIPv4`, checksum/LSO offloads) that were required for stable VirtIO/Windows 10 iSCSI boot.
  3. Disables pagefile configuration (`AutomaticManagedPagefile = $false` / `PagingFiles = @()`), **but** if the admin shuts down and captures immediately without rebooting once first, `C:\pagefile.sys` still exists on disk and triggers a validation warning in `ictd-provision/src/validate.rs`.

### 4. No Built-in VHDX Flatten / Standalone Export in Server or Console (Missing Feature)
- **Location:** `ictd-core` / `ictd-api` / `ictd-console`.
- **Impact:** Admins cannot export/merge a version chain (`v001` + `v002` + ...) into one portable `.vhdx` from the UI/CLI; currently requires manually running `diskpart` `create vdisk file=... source=... type=expandable` on a Windows admin shell (or adding a server-side `create_dynamic(VhdxChain::open(vNNN))` export job).

### 5. Real Physical Lab Hardware & Multi-Client Boot Storm Untested (Pending Verification)
- **Unverified areas:**
  - `P0.3 / P0.4 / P0.7` & `E1–E12`: End-to-end boot on real `172.30.x.x` lab PCs (Intel/Realtek NICs, real UEFI & Legacy BIOS firmware, domain/workgroup lab switches).
  - **Legacy BIOS (`undionly.kpxe`):** Only UEFI (`ipxe.efi`) has been booted end-to-end on Windows 10; Legacy BIOS MBR Windows boot needs an actual VM/hardware smoke test.
  - **`P9.2` Performance & 25-PC Boot Storm:** `diskspd` and 25 concurrent iSCSI boots on 1 Gbps Ethernet have not been run yet (nor `app_cache_mb` read caching beyond the OS page cache per `ADR-007`).

### 6. Minor Code & Operational Sharp Edges Found During Audit
- **Firewall rules hardcode ports (`crates/ictd-winapi/src/firewall.rs`):** `add_firewall_rules` hardcodes UDP `67,69,4011` and TCP `8080,3260` instead of reading `Config`'s custom `http_boot_port` / `iscsi.port`, and `remove_firewall_rules` matches the English string `"no rules match"`.
- **Minor DB/config validation omissions:** `Config::validate()` (`crates/ictd-common/src/config.rs`) doesn't check `iscsi.port != 0` or `io_threads > 0`; `ictd-db` (`apply_migrations` in `lib.rs`) only creates schema once when `schema_version` is absent (no incremental migration runner yet for future `v2+` schemas).
- **No initial git commits & dev workspace clutter:** `git` repository is initialized with zero commits; `D:\ICTDiskless\images\` on the dev machine still holds intermediate test images (`tiny10efivirtio`, `tiny10virtio2..5`, etc.), and `ictd-prep` / `ictd-agent` shortcuts were left on the test master's desktop.
- **MVP architectural limits by design:** Secure Boot must be off (`ADR-013`), 4Kn physical+logical disks are unsupported (512B logical required), single LUN 0 only, and Windows-only host.
