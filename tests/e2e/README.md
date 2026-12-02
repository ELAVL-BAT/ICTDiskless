# ICTDiskless End-to-End Lab Test Checklist (E1–E12)

This document describes how to set up the isolated Hyper-V test lab, run elevated Windows integration tests, and verify all **E1–E12** end-to-end acceptance scenarios (`IMPLEMENTATION_PLAN.md` §14.4).

---

## 1. Prerequisites

1. **Build release binaries:**
   ```powershell
   cargo build --release
   ```
2. **Build iPXE binaries (in WSL Ubuntu):**
   ```bash
   bash tools/ipxe/build.sh
   ```
   Verify `assets/ipxe/undionly.kpxe`, `assets/ipxe/snponly.efi`, `assets/ipxe/ipxe.efi`, and `assets/ipxe/SOURCE.txt` exist.
3. **Create the Hyper-V Test Lab (Administrator PowerShell):**
   ```powershell
   .\tools\lab\New-IctdTestLab.ps1
   ```
   This creates:
   - Hyper-V Internal switch **`ICTD-Lab`** with host IP **`192.168.100.1/24`**
   - **`ictd-uefi-01`**: Gen2 UEFI VM, Secure Boot OFF, 4 GB RAM, Network first, no disk
   - **`ictd-bios-01`**: Gen1 BIOS VM, Legacy Network Adapter first, 4 GB RAM, no disk

> **Note on Hyper-V vs. Real Hardware:**
> Hyper-V VMs validate PXE, iPXE, registration prompts, firmware checks, and iSCSI login/boot. Full Windows desktop boot over iSCSI inside Hyper-V depends on the synthetic NIC driver (`netvsc`) being boot-critical; if Windows Setup/boot inside Gen2 fails at `INACCESSIBLE_BOOT_DEVICE`, use VirtualBox (Intel PRO/1000 NIC) or a real lab PC on a dedicated switch (`172.30.x.x` ProxyDHCP or `192.168.100.x` Full DHCP). **Final acceptance must pass on real lab hardware.**

---

## 2. Running Elevated Rust Tests (`#[ignore]`)

Unit tests run without elevation:
```powershell
cargo test --workspace
```

Tests that require **Administrator privileges** (raw virtdisk attach/detach, offline registry hive loading `RegLoadAppKeyW`, privileged ports `< 1024`, Windows Service / firewall integration) are marked `#[ignore = "requires admin"]`. Run them from an **Administrator PowerShell**:
```powershell
cargo test --workspace -- --ignored
```

For live server diagnostics & foreground run (also from an **Administrator PowerShell**):
```powershell
.\target\release\ictd-server.exe check
.\target\release\ictd-server.exe run
```

---

## 3. End-to-End Acceptance Checklist (E1–E12)

Configure ICTDiskless with a prepared master UEFI VHDX (built with `tools/image-prep/ictd-prep.ps1 -Finalize`) imported and activated, then verify every scenario:

| ID | Scenario | Steps | Expected Result | Pass? |
|----|----------|-------|-----------------|-------|
| **E1** | Unknown UEFI PC boots | Boot `ictd-uefi-01` (or UEFI lab PC) via PXE. Enter `LAB1-PC01` at the iPXE prompt. | Name prompt appears, `LAB1-PC01` is saved in DB, L1 is provisioned, Windows boots to desktop, `hostname` returns `LAB1-PC01`, and `ictd-console` shows status **Online**. | [ ] |
| **E2** | Duplicate name | Boot a second unknown PC and enter `LAB1-PC01` (or `lab1-pc01`). | Error shown (`Name LAB1-PC01 is already used by ...`) and iPXE re-prompts for a name. | [ ] |
| **E3** | Invalid name | At registration prompt, test `PC 01`, `1234`, and a 16+ character name. | Clear validation error shown on screen and iPXE re-prompts. | [ ] |
| **E4** | Second boot | Reboot `LAB1-PC01`. | No name prompt appears; `LAB1-PC01` skips straight to `sanboot` and reaches the Windows desktop in **< 60 s**. | [ ] |
| **E5** | Restore mode | On `LAB1-PC01` (mode = `restore`), create `C:\Users\Public\Desktop\test.txt`, then reboot. | After reboot, `test.txt` is gone (L2 writeback reset). | [ ] |
| **E6** | Persistent mode | Switch `LAB1-PC01` to `persistent` in `ictd-console`, create `persist.txt` on desktop, then reboot. | After reboot, `persist.txt` is still present. | [ ] |
| **E7** | Rename in console | Rename `LAB1-PC01` to `LAB1-PC09` in `ictd-console`, then reboot the client. | Next boot re-provisions L1, Windows `hostname` returns `LAB1-PC09`, and no `hostname_mismatch` warning appears. | [ ] |
| **E8** | 10 clients boot at once | Power on 10 lab PCs simultaneously via WoL or power strip. | All 10 clients reach the Windows desktop cleanly with zero server errors or iSCSI drops. | [ ] |
| **E9** | Network cable disconnect (5 s) | While `LAB1-PC01` is idle/running on desktop, unplug server or client Ethernet cable for 5 s, then reconnect. | Client survives without BSOD (iSCSI reconnects within `MaxRequestHoldTime=120` / `LinkDownTime=30`). | [ ] |
| **E10** | Server service restart (client offline) | Power off `LAB1-PC01`, restart `ICTDiskless` service (`Restart-Service ICTDiskless`), then boot `LAB1-PC01`. | Client boots normally after service restart. | [ ] |
| **E11** | BIOS PC with UEFI image | Boot `ictd-bios-01` (Legacy BIOS) while only a UEFI image is assigned/default. | Clear error message displayed on screen (`Image is UEFI but this PC booted BIOS`), no hang or silent crash. | [ ] |
| **E12** | Edit session + commit | Keep `LAB1-PC02` running on `v001.vhdx`. Start an **Edit** session on `LAB1-PC01`, install an app/marker file, run `ictd-prep.ps1 -Finalize`, shut down, **Commit** (`v002.vhdx`), and **Activate**. Reboot `LAB1-PC02`. | `LAB1-PC02` continues running cleanly on `v001.vhdx` during editing, and sees the new `v002.vhdx` changes after reboot. | [ ] |

---

## 4. Agent & Remote Control Verification (Phase 8)

Once `ictd-agent.exe` (`ICTDisklessAgent`) is installed inside the master image:
1. Verify `ictd-console` shows **Online**, current IPv4, uptime, and the active logged-in Windows username within 15 seconds of login.
2. Verify **Send Message** displays a popup dialog on the client desktop (`msg.exe * <text>`).
3. Verify **Logoff**, **Reboot**, and **Shutdown** commands execute cleanly on single and multi-selected clients.
4. Verify **Wake-on-LAN** powers on an offline physical lab PC.
5. Verify **Edit Mode Idle**: when booted into an edit session without `C:\ProgramData\ICTDiskless\client.json`, `ictd-agent` stays running and idles without errors in `C:\ProgramData\ICTDiskless\logs\ictd-agent.log`.
