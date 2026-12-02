# ICTDiskless Administrator User Guide

Welcome to **ICTDiskless**, a network boot (PXE + iSCSI) server designed for school computer labs. With ICTDiskless, all lab PCs boot Windows over the network from a single read-only master disk image stored on your server—keeping every student PC fast, consistent, and automatically reset after every reboot.

---

## 1. Lab Hardware & Network Setup (`172.30.x.x` 25-PC Gigabit Lab)

### Recommended Server Hardware
- **OS:** Windows 10/11 Pro, Enterprise, or Windows Server (64-bit)
- **Storage:** Fast NVMe or SATA SSD for the data directory (default `D:\ICTDiskless`)
- **RAM:** 16 GB+ recommended (Windows OS file cache serves repeated boot reads from memory)
- **Network:** 1 Gbps NIC minimum (10 Gbps server uplink recommended for 25+ PCs booting simultaneously)
- **Server Power & Antivirus:**
  - Set Windows Power Plan to **High Performance** and **never sleep**.
  - Exclude your data directory (`D:\ICTDiskless`) from Windows Defender real-time scanning so antivirus scans do not slow down lab boots. (The installer configures both automatically.)

### Network Topology: ProxyDHCP on a Shared School Network (`172.30.x.x`)
In a typical school lab on a shared `172.30.x.x` network, your school router or Windows/Linux DHCP server already assigns IP addresses to lab PCs.

- **Use `dhcp.mode = "proxy"` (ProxyDHCP — default):**
  - ICTDiskless listens on UDP ports `67` and `4011` on your server's lab IP (for example `172.30.1.18`).
  - Your school DHCP server continues to assign IP addresses, subnet masks, gateways, and DNS.
  - ICTDiskless **only** answers PXE boot requests, telling lab PCs to load iPXE over TFTP (`UDP 69`) and boot over HTTP (`TCP 8080`) + iSCSI (`TCP 3260`).
- **Important Router & Switch Rules:**
  1. **Long DHCP leases:** Set the school DHCP lease time for the lab subnet to **at least 24 hours (1 day)**, or configure static DHCP reservations. If a PC's IP address changes while Windows is running over iSCSI, Windows will lose its system disk.
  2. **Do not enable PXE Options 66/67 on the school router** while using ProxyDHCP.
  3. **Enable PortFast / Edge Port** on all switch ports connected to lab PCs. Spanning Tree Protocol (STP) delays of 30 seconds cause PXE boot timeouts.
  4. **Disable Energy-Efficient Ethernet (EEE / Green Ethernet)** on the switch if PCs experience random link drops.

> **Isolated Lab Option (`dhcp.mode = "full"`):** If your lab switch is physically isolated from the school LAN (no external DHCP server), set `dhcp.mode = "full"` in Settings so ICTDiskless assigns `192.168.100.x` IP addresses directly. Never enable Windows "Internet Connection Sharing (ICS)" on the lab interface, as ICS conflicts with UDP port 67.

### Client BIOS / UEFI Requirements
On **every** lab PC:
1. **Disable Secure Boot** (required in MVP so the unsigned iPXE network bootloader can start).
2. Set **Network / PXE IPv4** as the first boot device (or enable UEFI Network Stack / PXE ROM).
3. **Enable Wake-on-LAN (WoL)** in BIOS/UEFI if you want to power on the lab remotely from `ictd-console.exe`.
4. **Keep firmware mode consistent:** A UEFI (GPT) master image only boots UEFI PCs; a Legacy BIOS (MBR) master image only boots Legacy BIOS PCs. **UEFI is strongly recommended.**

---

## 2. Creating and Importing the Master Image (`.vhdx`)

Your master image must be built on (or include drivers for) the **same NIC and chipset** used by your lab PCs. Ideally, all 25 PCs in the lab are the same hardware model.

### Method A: Install Windows Directly Over iSCSI (Recommended)
1. Open **ICTDiskless Console** (`ictd-console.exe`), go to **Images**, and click **New install session**.
2. Choose an image name (e.g. `win11-edu`), size (**80–120 GB**), firmware (**UEFI**), and select one registered **reference PC** in your lab.
3. Plug a Windows 11/10 USB installer into that reference PC and set boot order to **Network first, USB second** (or press the BIOS one-time boot menu after iPXE hooks the disk).
4. Power on the reference PC. iPXE connects the blank iSCSI disk and exits to the USB Windows Setup.
5. Install Windows onto the iSCSI disk as normal. Windows Setup automatically marks the Microsoft iSCSI Initiator (`msiscsi`) and NIC driver as boot-critical.
6. Complete Windows OOBE (create a local admin account), install your lab NIC/chipset drivers (use vendor drivers for Realtek NICs rather than generic Windows Update drivers), and install school applications (browser, Office, IDE, etc.).
7. **Prepare the image before shutting down:** Copy `ictd-prep.ps1` and `ictd-agent.exe` (from `C:\Program Files\ICTDiskless\`) to the reference PC, open an **Administrator PowerShell**, and run:
   ```powershell
   .\ictd-prep.ps1 -Finalize
   ```
   This script automatically:
   - Disables hibernation and **Fast Startup** (critical—Fast Startup bypasses per-PC hostname injection)
   - Disables automatic pagefile, System Restore, and scheduled defragmentation
   - Disables NIC power management and Energy-Efficient Ethernet (`*EEE`) so the disk never drops
   - Disables Automatic Repair loops (`bcdedit`) and Windows Update auto-restarts
   - Increases iSCSI timeouts (`MaxRequestHoldTime = 120`, `LinkDownTime = 30`)
   - Installs `ictd-agent.exe` as the `ICTDisklessAgent` Windows service
   - Clears temp files, event logs, DNS cache, and removes any `client.json`
8. **Shut down Windows cleanly** (do not force power-off).
9. In **ICTDiskless Console → Images**, click **Commit** to seal `v001.vhdx` and then **Activate**.

### Method B: Convert an Existing Local-Disk PC (Alternative)
1. On a reference PC with Windows, drivers, and apps installed on its local drive, run an elevated PowerShell:
   ```powershell
   .\ictd-prep.ps1 -EnableIscsiBoot -Finalize
   ```
   `-EnableIscsiBoot` configures `msiscsi` and the active wired NIC driver to start at boot (`Start = 0`).
2. Shut down or capture the system drive to `.vhdx` using **Sysinternals Disk2vhd** (check **Use VHDX**).
3. Copy the `.vhdx` to the server and import it via **Images → Import Image** in the console.

---

## 3. First-Boot PC Naming

When an unknown lab PC boots via PXE for the first time (with `clients.registration = "prompt"`):
1. iPXE loads over TFTP and prompts on screen:
   ```text
   Enter PC name:
   ```
2. Type a valid hostname such as **`LAB1-PC01`** and press **Enter**.
   - Rules: **1–15 characters**, letters `A–Z`, digits `0–9`, and hyphens `-` only. No spaces, cannot start/end with `-`, cannot be all numbers, and must be unique across the lab.
3. ICTDiskless registers the PC's MAC address, creates a small per-client differencing disk (`L1`), injects the PC name into the offline Windows registry, and creates `C:\ProgramData\ICTDiskless\client.json`.
4. Within a few seconds, Windows boots automatically with hostname `LAB1-PC01`.
5. On every **subsequent boot**, the prompt is skipped and the PC boots straight into Windows.

You can also rename any PC later from **ICTDiskless Console → Clients**; the new hostname takes effect automatically on that PC's next boot.

---

## 4. Restore Mode vs. Persistent Mode

Each client in **Clients** has a **Mode** setting:

| Mode | Behavior on Reboot | Best Used For |
|------|--------------------|---------------|
| **Restore** *(default)* | All disk writes during the session go to a per-client writeback file (`L2`), which is **wiped clean on the next boot**. | Student lab PCs—resets user files, browser history, malware, or accidental system changes every reboot. |
| **Persistent** | The writeback file (`L2`) is **kept across reboots**. | Teacher workstation, exam proctor PC, or specialized test machines that must retain local changes. |

---

## 5. Updating the Master Image (Edit Mode)

You never modify an active master `.vhdx` directly while students are using it. Instead, use **Edit Mode**:
1. In **ICTDiskless Console → Images**, select the active image and click **Start Edit Session**.
2. Choose a reference PC (for example `LAB1-PC01`) and reboot that PC.
3. That PC boots into a new writable version child (`v002.vhdx`) instead of its normal student overlay. **Running students on `v001.vhdx` are completely unaffected.**
4. Install software updates or Windows updates on the reference PC.
5. Before shutting down, run in an elevated PowerShell:
   ```powershell
   .\ictd-prep.ps1 -Finalize
   ```
   *(Make sure `client.json` is removed by `-Finalize` and hibernation/Fast Startup remain disabled.)*
6. Shut down the reference PC cleanly.
7. In **ICTDiskless Console → Images**, click **Commit** and then **Activate** `v002.vhdx`.
8. Each lab PC automatically switches to `v002.vhdx` on its next reboot.

---

## 6. Remote Management (`ictd-agent`)

When `ictd-agent.exe` is installed in the master image (`ICTDisklessAgent` service):
- Running PCs report **Online** status, IP address, uptime, and the currently logged-in Windows user every 15 seconds.
- If a PC's Windows computer name does not match its assigned ICTDiskless name, a **hostname mismatch** warning appears in the console.
- From **Clients**, you can select one PC or the entire lab and send:
  - **Wake (WoL)** — powers on offline PCs whose BIOS supports Wake-on-LAN
  - **Send Message** — displays a pop-up notice on student screens (e.g. *"Lab closes in 5 minutes"*)
  - **Logoff / Reboot / Shutdown** — cleanly logs off, restarts, or powers off lab PCs

---

## 7. Quick Troubleshooting

| Symptom | Likely Cause | Fix |
|---------|--------------|-----|
| PXE times out before getting an IP | Switch Spanning Tree delay | Enable **PortFast / Edge Port** on lab switch ports. |
| UEFI PC refuses to run `snponly.efi` | **Secure Boot** is enabled | Disable Secure Boot in client UEFI setup. |
| `Error: Image is UEFI but this PC booted BIOS` | Firmware mode mismatch | Switch client BIOS/UEFI boot mode to match the image. |
| Client always boots with the master's old name | **Fast Startup** was left enabled | Boot into Edit Mode and run `ictd-prep.ps1 -Finalize`. |
| Windows BSODs (`INACCESSIBLE_BOOT_DEVICE` or sudden hang) | NIC power saving or IP lease changed | Run `ictd-prep.ps1` (disables NIC sleep / EEE) and increase school DHCP lease time to ≥ 24 hours. |
| Server fails to bind UDP port 67 | Windows ICS (`SharedAccess`) or Windows DHCP Server role is using the lab IP | Disable ICS / conflicting DHCP on the lab NIC. |

---

## 8. Open-Source Notice (iPXE — GPLv2)

ICTDiskless ships prebuilt **iPXE** network boot binaries (`undionly.kpxe`, `snponly.efi`, `ipxe.efi`) in `assets\ipxe\` and loads them over TFTP onto client PCs without linking iPXE into ICTDiskless executables. iPXE is licensed under the **GNU General Public License v2 (GPLv2)**.

In accordance with GPLv2:
- The exact upstream iPXE commit hash and build timestamp are recorded in `assets\ipxe\SOURCE.txt` and `tools\ipxe\IPXE_COMMIT`.
- Upstream iPXE source code is available at: **https://github.com/ipxe/ipxe**
- All ICTDiskless build scripts, embedded boot script, and configuration headers used to build those binaries are included in this repository under **`tools/ipxe/`**:
  - `tools/ipxe/build.sh`
  - `tools/ipxe/embed.ipxe`
  - `tools/ipxe/IPXE_COMMIT`
  - `tools/ipxe/config/local/branding.h`
  - `tools/ipxe/config/local/console.h`
  - `tools/ipxe/config/local/general.h`
