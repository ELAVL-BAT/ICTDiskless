# ICTDiskless — Implementation Plan

> **Status:** Planning (nothing is built yet)
> **Audience:** The developer and any AI coding agent building this project.
> **Companion file:** [MUSTREAD.md](MUSTREAD.md). Read it first in every session. It holds the rules, the current status and the decision log. This file is the full blueprint.

---

## Table of Contents

1. [Vision and Scope](#1-vision-and-scope)
2. [Glossary](#2-glossary)
3. [How Diskless Boot Works](#3-how-diskless-boot-works)
4. [System Architecture](#4-system-architecture)
5. [Technology Stack and Architecture Decisions](#5-technology-stack-and-architecture-decisions)
6. [Repository Structure](#6-repository-structure)
7. [Configuration and Data Layout](#7-configuration-and-data-layout)
8. [Data Model (SQLite)](#8-data-model-sqlite)
9. [Component Specifications](#9-component-specifications)
   - 9.1 [Network Interface Binding](#91-network-interface-binding)
   - 9.2 [DHCP and ProxyDHCP Server](#92-dhcp-and-proxydhcp-server)
   - 9.3 [TFTP Server](#93-tftp-server)
   - 9.4 [iPXE: Build, Embedded Script, Generated Scripts](#94-ipxe-build-embedded-script-generated-scripts)
   - 9.5 [HTTP Boot API](#95-http-boot-api)
   - 9.6 [Storage Engine](#96-storage-engine)
   - 9.7 [iSCSI Target](#97-iscsi-target)
   - 9.8 [Provisioner and Hostname Injection](#98-provisioner-and-hostname-injection)
   - 9.9 [Client Lifecycle and State Machine](#99-client-lifecycle-and-state-machine)
   - 9.10 [Image Management](#910-image-management)
   - 9.11 [Admin REST API](#911-admin-rest-api)
   - 9.12 [Admin Console GUI](#912-admin-console-gui)
   - 9.13 [Client Agent](#913-client-agent)
   - 9.14 [Windows Service, Installer, Firewall](#914-windows-service-installer-firewall)
10. [Creating the Master VHDX](#10-creating-the-master-vhdx)
11. [Deployment: Network Topology and Hardware Sizing](#11-deployment-network-topology-and-hardware-sizing)
12. [Security Model](#12-security-model)
13. [Performance Design and Targets](#13-performance-design-and-targets)
14. [Testing Strategy](#14-testing-strategy)
15. [Phased Roadmap (Tasks and Acceptance Criteria)](#15-phased-roadmap-tasks-and-acceptance-criteria)
16. [Risks and Mitigations](#16-risks-and-mitigations)
17. [Open Decisions](#17-open-decisions)
18. [References](#18-references)

---

## 1. Vision and Scope

### 1.1 Problem

A school computer lab has many PCs. Each one has its own local Windows install that drifts over time: students install things, settings change, malware appears, and disks fail. Updating software means touching every PC by hand.

### 1.2 Solution

**ICTDiskless** is a Windows application, similar in concept to CCBoot. It runs on one **server PC** and boots every **lab PC** over the network from a single **master Windows image (VHDX)**. The lab PCs need no local disk.

- The admin brings a premade **master VHDX** and imports it.
- A lab PC is set to network boot (PXE). On its **first boot** it shows a text prompt: **"Enter PC name"**. The operator types a name (for example `LAB1-PC01`). The name is saved on the server, bound to the PC's MAC address.
- The PC then boots Windows from the server. Windows starts with that computer name already set.
- The server's admin console shows the PC as an **active client**, with its name, IP, status and image.
- On every later boot the PC skips the prompt and boots straight into Windows under its saved name.
- By default every reboot **restores** the PC to the clean master state (restore mode).

### 1.3 Goals (MVP, the minimum viable product)

| # | Goal |
|---|------|
| G1 | One native Windows server app (no IIS, no WDS, no Windows Server roles needed). It runs on Windows 10/11 Pro or Windows Server 2019+. |
| G2 | PXE boot for **UEFI** and **Legacy BIOS** clients through iPXE. |
| G3 | **First-boot registration prompt** for the PC name, validated against Windows naming rules and checked for uniqueness. |
| G4 | Boot Windows 10/11 from a shared, **read-only master VHDX** over iSCSI. |
| G5 | Each client boots with its **own computer name**, set before Windows starts. |
| G6 | **Restore mode:** client changes are thrown away on reboot. |
| G7 | Admin console: list of clients with live status (Offline / PXE / Booting / Online), rename, delete, reset. |
| G8 | Runs as a Windows Service, so the server keeps working without anyone logged in. |

### 1.4 Post-MVP Goals

| # | Goal |
|---|------|
| P1 | **Edit mode ("super client"):** boot one PC into the master read-write, install software, then commit it as a new image version. |
| P2 | **Install mode:** create a brand-new master by installing Windows directly onto the server from a reference PC. |
| P3 | Persistent mode per client (changes survive reboot). |
| P4 | Client agent: heartbeat, logged-in user, remote shutdown/reboot/message. |
| P5 | Wake-on-LAN, client groups, multiple images, CSV import/export. |
| P6 | iSCSI CHAP authentication, an installer, auto-generated firewall rules. |
| P7 | Performance: an application-level RAM cache, IO pipelining, optional use of the client's local disk as write cache. |

### 1.5 Non-Goals (explicitly out of scope)

- Linux/macOS clients (the architecture does not prevent them, but they are not targeted).
- Running the server on Linux.
- Secure Boot on clients for the MVP (see ADR-013).
- Wi-Fi network boot (PXE needs wired Ethernet).
- Mixed lab hardware without matching NIC drivers in the image (see §10.5).

---

## 2. Glossary

| Term | Meaning |
|------|---------|
| **Server** | The PC that runs `ictd-server.exe`. It stores images and serves the boot. |
| **Client** | A lab PC that boots diskless from the server. |
| **PXE** | Preboot eXecution Environment. Firmware feature that loads a boot program over the network using DHCP + TFTP. |
| **iPXE** | Open-source network boot firmware (GPLv2). It is chain-loaded through PXE and adds HTTP, scripting, a text prompt (`read`) and iSCSI SAN boot. |
| **DHCP / ProxyDHCP** | DHCP gives IP addresses. ProxyDHCP gives **only boot information** and lives alongside an existing DHCP server (for example the school router). |
| **TFTP** | Trivial File Transfer Protocol. Used only to send the small iPXE binary to PXE firmware. |
| **iSCSI** | SCSI over TCP (RFC 7143). The client sees a remote disk as a local disk. |
| **Target / Initiator** | iSCSI server side / iSCSI client side. ICTDiskless implements the **target**. iPXE and Windows act as **initiators**. |
| **IQN** | iSCSI Qualified Name, for example `iqn.2026-11.id.ictdiskless:client.0007`. |
| **iBFT** | iSCSI Boot Firmware Table. An ACPI table that iPXE builds so Windows knows which iSCSI disk it booted from and keeps using it. |
| **VHDX** | Microsoft virtual disk format (spec: MS-VHDX). Supports dynamic and **differencing** (child → parent) disks. |
| **Master / Image** | The golden Windows disk. Made of one or more **image versions** (`v001.vhdx` as the base, `v002.vhdx` as a differencing child of v001, and so on). |
| **Layer 0 (L0)** | The image version chain. Always **read-only** while serving. |
| **Layer 1 (L1) / Client layer** | A small per-client differencing VHDX on top of L0. It holds that client's **computer name** (injected into the registry). |
| **Layer 2 (L2) / Writeback** | A per-client overlay file (`.wb`, our own format) that receives **all writes** made by the running client. Deleted on reboot in restore mode. |
| **Restore mode** | L2 is discarded at every new boot. |
| **Persistent mode** | L2 is kept across boots. |
| **Edit mode** | One client boots L0 with a persistent L2. On commit, L2 becomes a new image version. |
| **Install mode** | A blank disk (zeros) plus L2, used to install Windows from scratch. On commit it becomes `v001.vhdx`. |
| **Provisioning** | Server-side preparation of a client's L1 (create the differencing VHDX and inject the hostname). |
| **virtdisk** | The Windows API (`virtdisk.dll`) to create, attach and detach VHD/VHDX files. Built into Windows. |
| **Hive injection** | Editing the Windows registry inside an image while it is offline (not running). Done with `RegLoadAppKeyW`. |

---

## 3. How Diskless Boot Works

### 3.1 Big Picture

```mermaid
flowchart LR
    subgraph Client["Lab PC (no disk)"]
        FW["UEFI/BIOS PXE ROM"] --> IPXE["iPXE"]
        IPXE --> WBM["Windows Boot Manager / winload"]
        WBM --> WK["Windows kernel + msiscsi (iBFT)"]
    end
    subgraph Server["ICTDiskless Server (ictd-server.exe)"]
        DHCP["DHCP / ProxyDHCP :67 :4011"]
        TFTP["TFTP :69"]
        HTTP["HTTP Boot API :8080"]
        ISCSI["iSCSI Target :3260"]
        STORE["Storage Engine L0+L1+L2"]
        CM["Client Manager + SQLite"]
    end
    FW -- "1 DHCP" --> DHCP
    FW -- "2 TFTP iPXE binary" --> TFTP
    IPXE -- "3 DHCP again" --> DHCP
    IPXE -- "4 GET boot.ipxe / register" --> HTTP
    HTTP --> CM
    IPXE -- "5 sanboot iSCSI" --> ISCSI
    WK -- "6 iSCSI re-login (Windows)" --> ISCSI
    ISCSI --> STORE
```

### 3.2 Detailed Boot Sequence (first boot of an unknown PC)

```mermaid
sequenceDiagram
    autonumber
    participant PC as Lab PC firmware
    participant IP as iPXE (on PC)
    participant D as DHCP/Proxy
    participant T as TFTP
    participant H as HTTP Boot API
    participant P as Provisioner
    participant I as iSCSI Target
    participant W as Windows (on PC)

    PC->>D: DHCPDISCOVER (option 60 PXEClient, option 93 arch)
    D-->>PC: OFFER (IP or proxy-only, next-server, file=snponly.efi/undionly.kpxe)
    PC->>T: TFTP RRQ snponly.efi
    T-->>PC: iPXE binary (with embedded script)
    IP->>D: DHCPDISCOVER (user-class "iPXE")
    D-->>IP: OFFER (file=http://server:8080/boot.ipxe)
    IP->>H: GET /boot.ipxe?mac=..&platform=efi&uuid=..
    H-->>IP: Registration script (MAC unknown)
    Note over IP: Screen: "Enter PC name:" (operator types LAB1-PC01)
    IP->>H: GET /register.ipxe?mac=..&name=LAB1-PC01
    H->>P: create client, provision L1 (async)
    H-->>IP: "Saved. Preparing..." + poll script
    loop until ready
        IP->>H: GET /wait.ipxe?mac=..
        H-->>IP: sleep 2 + retry  OR  sanboot script
    end
    IP->>I: iSCSI login (target client.0007) + READs (boot manager, winload)
    Note over IP: iPXE installs iBFT ACPI table
    IP->>W: hands control to Windows kernel
    W->>I: NEW iSCSI login (from iBFT data), continues boot
    I-->>W: blocks from L2 → L1 → L0
    Note over W: Computer name = LAB1-PC01 (from L1 registry)
    W->>H: (optional agent) heartbeat → status Online
```

On later boots, steps 7 to 12 are replaced by: `GET /boot.ipxe`, then the server resets L2 (restore mode), makes sure L1 is up to date, and returns the `sanboot` script right away.

### 3.3 Why this design

| Choice | Reason |
|--------|--------|
| **PXE → iPXE chain-load** | PXE alone only speaks TFTP and has no scripting. iPXE gives us HTTP, a text prompt (`read`), SMBIOS info, and **iSCSI SAN boot with iBFT**, which is what Windows needs to keep booting from the network disk. |
| **iSCSI** (not SMB/NFS) | Windows has **native iSCSI boot support** through iBFT. No custom kernel driver is needed. CCBoot and similar tools use the same approach. |
| **Own iSCSI target** | Microsoft's iSCSI Target Server exists only on Windows Server. Writing our own target lets us run on Windows 10/11 and lets us implement layering (L0/L1/L2) and shared caching. |
| **Hostname set by offline registry injection** | Windows reads its computer name very early in boot. Changing it from inside Windows needs a reboot. Writing it into the client's L1 registry **before** boot means Windows starts with the right name on the first boot. |
| **Read-only master + per-client overlay** | One image serves the whole lab. Every reboot is clean. Students cannot damage the master. |

---

## 4. System Architecture

### 4.1 Processes

| Binary | Runs on | Role |
|--------|---------|------|
| `ictd-server.exe` | Server | **All network services and logic.** Runs as a Windows Service (LocalSystem) or in console mode for development. |
| `ictd-console.exe` | Server (or admin PC later) | Admin GUI. Talks to the server through the **localhost admin REST API** using a token. |
| `ictd-agent.exe` | Inside the master image (every client) | Optional service: heartbeat, hostname check, remote power commands. |

### 4.2 Server Internal Components

```mermaid
flowchart TB
    subgraph SVC["ictd-server.exe"]
        CFG["Config + Logging"]
        DB[("SQLite ictd.sqlite3")]
        BUS["Event Bus (tokio broadcast)"]
        NET["NIC Binding"]
        DHCP["DHCP / ProxyDHCP"]
        TFTP["TFTP"]
        BOOT["HTTP Boot API + iPXE script generator"]
        API["Admin REST API (127.0.0.1)"]
        CMGR["ClientManager"]
        IMGR["ImageManager"]
        PROV["Provisioner (virtdisk + hive injection)"]
        SREG["SessionRegistry (live iSCSI sessions)"]
        ISCSI["iSCSI Target"]
        STOR["Storage Engine: VhdxChain, Overlay, ZeroDevice"]
    end
    NET --> DHCP & TFTP & BOOT & ISCSI
    BOOT --> CMGR
    API --> CMGR & IMGR
    CMGR --> PROV & DB & SREG
    IMGR --> PROV & DB & STOR
    ISCSI --> SREG --> STOR
    CMGR & ISCSI & DHCP & BOOT --> BUS
    API --> BUS
```

### 4.3 Concurrency Model

- **Tokio multi-threaded runtime** for all network services.
- One tokio task per UDP service (DHCP 67, ProxyDHCP 4011, TFTP 69) plus one task per TFTP transfer.
- One tokio task per iSCSI TCP connection.
- **Disk IO** goes through a dedicated blocking thread pool (`tokio::task::spawn_blocking`, or a fixed pool of `io_threads` workers fed by a channel). Storage code is synchronous (`BlockDevice` trait) so it is easy to test.
- **Provisioning** (virtdisk attach/detach, registry) runs in a **single-worker queue**, so only one attach happens at a time. This avoids Windows mount races.
- Shared state: `Arc<...>` with `parking_lot::RwLock` / `Mutex`. Never hold a lock across an `.await`.
- The **event bus** (`tokio::sync::broadcast`) carries `ServerEvent`s (client status changes, logs). The admin API serves them to the GUI.

### 4.4 Disk Stack per Client Session

```mermaid
flowchart TB
    W["Client Windows sees: one SCSI disk (LUN 0)"] --> L2
    L2["L2 Writeback overlay (.wb) — read/write, per client"] -->|"cluster not written"| L1
    L1["L1 Client layer VHDX (differencing) — read-only at serve time, contains hostname"] -->|"block not present"| L0
    L0["L0 Image chain v00N.vhdx → ... → v001.vhdx — read-only, shared by all clients"]
```

**Golden invariant:** while a client is being served, **the host Windows never mounts any of that client's VHDX files.** L1 is mounted on the host only during provisioning, when no session for that client exists.

---

## 5. Technology Stack and Architecture Decisions

### 5.1 Stack

| Area | Choice | Notes |
|------|--------|-------|
| Language | **Rust (stable, MSVC toolchain, x86_64-pc-windows-msvc)** | Native `.exe`, no runtime, memory safety for protocol parsers, strong compiler checks that help AI-assisted development. |
| Async runtime | `tokio` (full) | |
| HTTP (boot API + admin API) | `axum` + `tower-http` | |
| Serialization | `serde`, `serde_json`, `toml` | |
| Database | `rusqlite` with `bundled` feature | Single file, no installation needed. |
| Logging | `tracing`, `tracing-subscriber`, `tracing-appender` (daily rolling) | |
| Windows APIs | `windows` crate (windows-rs) | Features: `Win32_Foundation`, `Win32_Storage_Vhd`, `Win32_Storage_FileSystem`, `Win32_System_Registry`, `Win32_System_Ioctl`, `Win32_System_IO`, `Win32_NetworkManagement_IpHelper`, `Win32_Networking_WinSock`, `Win32_System_Services`, `Win32_Security`, `Win32_System_Shutdown`, `Win32_System_RemoteDesktop`. |
| Windows Service | `windows-service` crate | |
| Sockets | `socket2` (broadcast, reuse, bind-to-interface) | |
| GUI | `eframe` / `egui` + `egui_extras` (tables) | Pure native, single exe, no web toolchain. |
| GUI → API client | `ureq` (blocking, in a background thread) | |
| Checksums | `crc32c` (VHDX headers, iSCSI digests) | |
| CLI | `clap` (derive) | |
| Errors | `thiserror` (libraries), `anyhow` (binaries) | |
| IDs | `uuid` | |
| Testing | built-in `cargo test`, `proptest` for codecs, `tempfile` | |
| Network boot firmware | **iPXE**, built from a pinned commit, binaries shipped in `assets/ipxe/` | GPLv2, see §9.4.6. |
| Installer | Inno Setup (`installer/ictd.iss`) | |

### 5.2 Architecture Decision Records (ADR)

Each ADR is also summarized in MUSTREAD.md. **Do not change an ADR without recording a new one.**

| ID | Decision | Rationale | Alternatives rejected |
|----|----------|-----------|-----------------------|
| ADR-001 | Rust, one Cargo workspace, statically linked CRT. | Native exe, safety, performance. | C# (.NET runtime / AOT limits with GUI), C++ (memory safety risk in protocol parsers). |
| ADR-002 | Boot chain: PXE → TFTP (iPXE only) → HTTP script → iSCSI `sanboot`. | TFTP is slow and limited, so it only carries the ~1 MB iPXE. Everything else uses HTTP/iSCSI. | WDS/RIS, pure TFTP boot of WinPE. |
| ADR-003 | The iSCSI target is implemented inside the app. | No Windows Server dependency. Full control of the layering. | MS iSCSI Target Server (Server only), StarWind (third party). |
| ADR-004 | Disk stack L0 (VHDX chain, own reader) + L1 (VHDX differencing created by virtdisk) + L2 (own `.wb` overlay). Host never mounts a disk that a client is using. | Avoids host mount corruption, enables shared read cache, keeps the master immutable. | Attaching each client's VHDX on the host and serving the raw `\\.\PhysicalDriveN` (host auto-mount risk, SAN policy dependence). |
| ADR-005 | The hostname is written by **offline registry injection** into L1 (`RegLoadAppKeyW`) before boot. The agent only verifies it. | Correct name on the very first boot, no extra reboot, no kernel driver. | Agent renames and reboots (bad UX), boot-start driver (needs signing). |
| ADR-006 | The master is **immutable**. Changes create a **new version** (differencing VHDX child). | Running clients are never affected. Instant rollback. | Editing the master in place. |
| ADR-007 | MVP relies on the **Windows file cache** for L0 reads (buffered IO). An app-level cache only comes later, and only if benchmarks show the need. | The OS cache is already shared across all readers of the same file. Simplest correct option. | Custom cache from day one. |
| ADR-008 | Metadata in SQLite, settings in TOML. | Robust, single file, easy backup. | JSON files (no transactions). |
| ADR-009 | The server is a Windows Service (LocalSystem). The GUI is a separate process using the localhost REST API with a token. | The lab keeps working without login. The GUI can crash without stopping boots. | GUI and engine in one process. |
| ADR-010 | GUI uses egui/eframe. | Single native exe, simple immediate-mode UI. | Tauri (needs a JS toolchain), WinUI (complex), Qt (licensing/toolchain). |
| ADR-011 | iPXE built from a pinned commit with an **embedded script**. BIOS: `undionly.kpxe`. UEFI: `snponly.efi`, with `ipxe.efi` as fallback. | Deterministic behavior and retry logic, independent of DHCP quirks. | Stock iPXE binaries. |
| ADR-012 | MVP iSCSI has no CHAP, but each target only accepts the client's current IP. CHAP is added later. | Simpler bring-up on an isolated lab network. | — |
| ADR-013 | Clients run with **Secure Boot disabled** in the MVP. | Self-built iPXE is not Microsoft-signed. | Signed shim chain (future). |
| ADR-014 | Name prompt in iPXE (`read`), validated on the server, with re-prompt on error. | Works before any OS loads. Needs no extra software on the client. | A WinPE-based registration UI (heavy). |

---

## 6. Repository Structure

```
ICTDiskless/
├─ MUSTREAD.md                      # Rules + status + decisions (read first)
├─ IMPLEMENTATION_PLAN.md           # This file
├─ README.md                        # Short user-facing intro (created in Phase 1)
├─ Cargo.toml                       # [workspace] members = crates/*
├─ rust-toolchain.toml              # channel = "stable", targets = ["x86_64-pc-windows-msvc"]
├─ .cargo/config.toml               # rustflags = ["-C", "target-feature=+crt-static"]
├─ .gitignore                       # target/, *.vhdx, *.wb, data/, assets/ipxe/*.efi (if built locally)
├─ crates/
│  ├─ ictd-common/                  # Shared types & utilities (no Windows-only code if possible)
│  │  └─ src/{lib.rs, config.rs, error.rs, mac.rs, client_name.rs, iqn.rs, logging.rs, paths.rs, events.rs}
│  ├─ ictd-db/                      # SQLite schema, migrations, repositories
│  │  └─ src/{lib.rs, migrations/0001_init.sql, clients.rs, images.rs, leases.rs, events.rs}
│  ├─ ictd-net/                     # NIC enumeration (GetAdaptersAddresses), socket helpers
│  │  └─ src/{lib.rs, interfaces.rs, udp.rs}
│  ├─ ictd-dhcp/                    # DHCP codec + full server + proxy server + lease store
│  │  └─ src/{lib.rs, packet.rs, options.rs, pxe.rs, full.rs, proxy.rs, leases.rs}
│  ├─ ictd-tftp/                    # Read-only TFTP server with blksize/tsize/windowsize
│  │  └─ src/{lib.rs, packet.rs, server.rs, transfer.rs}
│  ├─ ictd-boot/                    # HTTP boot API (axum Router) + iPXE script templates
│  │  └─ src/{lib.rs, routes.rs, scripts.rs, templates/*.ipxe}
│  ├─ ictd-storage/                 # BlockDevice trait + VHDX reader/writer + overlay + zero device
│  │  └─ src/{lib.rs, device.rs, zero.rs, rawfile.rs, overlay/{mod.rs, format.rs, journal.rs},
│  │          vhdx/{mod.rs, header.rs, region.rs, metadata.rs, bat.rs, bitmap.rs, parent.rs, log.rs, chain.rs, writer.rs}}
│  ├─ ictd-iscsi/                   # iSCSI target
│  │  └─ src/{lib.rs, pdu.rs, opcodes.rs, login.rs, params.rs, session.rs, connection.rs,
│  │          scsi/{mod.rs, cdb.rs, inquiry.rs, mode.rs, capacity.rs, rw.rs, sense.rs, luns.rs}, discovery.rs, digest.rs}
│  ├─ ictd-winapi/                  # Safe wrappers over unsafe Win32 calls (Windows only)
│  │  └─ src/{lib.rs, virtdisk.rs, volume.rs, disk_ioctl.rs, hive.rs, service.rs, firewall.rs, privileges.rs, sparse.rs}
│  ├─ ictd-provision/               # Client layer creation, hostname injection, image validation
│  │  └─ src/{lib.rs, layer.rs, inject.rs, validate.rs, queue.rs}
│  ├─ ictd-core/                    # Orchestration: ClientManager, ImageManager, SessionRegistry
│  │  └─ src/{lib.rs, client_manager.rs, image_manager.rs, sessions.rs, state.rs, wol.rs}
│  ├─ ictd-api/                     # Admin REST API + shared DTOs (also used by console)
│  │  └─ src/{lib.rs, dto.rs, routes.rs, auth.rs}
│  ├─ ictd-server/                  # BIN: ictd-server.exe
│  │  └─ src/{main.rs, cli.rs, service.rs, app.rs}
│  ├─ ictd-console/                 # BIN: ictd-console.exe (egui)
│  │  └─ src/{main.rs, api_client.rs, app.rs, views/{dashboard.rs, clients.rs, images.rs, network.rs, settings.rs, logs.rs}}
│  └─ ictd-agent/                   # BIN: ictd-agent.exe (client-side service)
│     └─ src/{main.rs, service.rs, heartbeat.rs, commands.rs}
├─ tools/
│  ├─ ipxe/
│  │  ├─ IPXE_COMMIT                # pinned upstream commit hash
│  │  ├─ build.sh                   # run in WSL/Linux; outputs to assets/ipxe/
│  │  ├─ embed.ipxe                 # embedded script (see §9.4.3)
│  │  └─ config/local/{general.h, console.h, branding.h}
│  ├─ image-prep/ictd-prep.ps1      # run INSIDE the master before commit (see §10.4)
│  ├─ lab/New-IctdTestLab.ps1       # creates Hyper-V test switch + VMs
│  └─ dev/{make-test-vhdx.ps1, hash-disk.ps1}
├─ assets/
│  ├─ ipxe/{undionly.kpxe, snponly.efi, ipxe.efi, SOURCE.txt}
│  └─ icons/
├─ installer/ictd.iss
├─ tests/
│  ├─ fixtures/                     # small VHDX files generated by tools/dev/make-test-vhdx.ps1 (git-ignored if large)
│  └─ e2e/README.md                 # manual end-to-end test procedures
└─ docs/
   ├─ adr/                          # one file per ADR after ADR-014
   ├─ protocol-notes/               # notes while implementing DHCP/iSCSI/VHDX
   └─ user-guide.md                 # for the school IT admin
```

**Dependency direction (no cycles):**
`common` ← `db`, `net`, `storage`, `winapi` ← `dhcp`, `tftp`, `iscsi`, `provision` ← `core` ← `boot`, `api` ← `server`.
`console` depends only on `api` (DTOs) and `common`. `agent` depends only on `common`.

---

## 7. Configuration and Data Layout

### 7.1 Config file: `C:\ProgramData\ICTDiskless\config.toml`

```toml
[server]
data_dir          = 'D:\ICTDiskless'          # images, client layers, writeback, db, logs
bind_ip           = "192.168.100.1"           # IP of the lab-facing NIC (chosen in GUI)
http_boot_port    = 8080                      # LAN-facing, iPXE scripts + agent API
admin_api_port    = 9180                      # bound to 127.0.0.1 only
log_level         = "info"

[dhcp]
mode              = "proxy"                   # "off" | "proxy" | "full"
# Used only when mode = "full":
pool_start        = "192.168.100.100"
pool_end          = "192.168.100.250"
subnet_mask       = "255.255.255.0"
router            = "192.168.100.1"
dns               = ["192.168.100.1", "8.8.8.8"]
lease_seconds     = 86400
fixed_ip_per_client = true                    # a registered client always gets the same IP

[tftp]
enabled           = true
max_block_size    = 1468
max_window_size   = 16

[iscsi]
port              = 3260
iqn_prefix        = "iqn.2026-11.id.ictdiskless"
max_recv_data_segment_length = 262144
max_burst_length  = 1048576
first_burst_length = 262144
require_chap      = false
nop_interval_secs = 10                        # NOP-In ping to detect dead sessions
session_timeout_secs = 30

[storage]
writeback_cluster_size = 4096
io_threads        = 8
app_cache_mb      = 0                         # 0 = rely on OS file cache (ADR-007)

[clients]
registration      = "prompt"                  # "prompt" | "auto" | "closed"
auto_name_pattern = "PC-{n:02}"               # used when registration = "auto"
default_mode      = "restore"                 # "restore" | "persistent"
allow_rename_at_boot = false
unknown_client_action = "prompt"              # "prompt" | "local_boot" | "poweroff"
```

Rules:

- The config is loaded at startup. Changes made through the admin API are written back atomically (write to `config.toml.tmp`, then rename).
- Every field has a default, so a missing field never crashes the server.
- `admin.token` (random 32 bytes, hex) is created in `C:\ProgramData\ICTDiskless\` at first start. Its ACL allows only Administrators and SYSTEM.

### 7.2 Data directory layout

```
D:\ICTDiskless\
├─ images\
│  └─ win11-edu\                      # image slug
│     ├─ image.json                   # cached metadata (DB is the source of truth)
│     ├─ v001.vhdx                    # base (from import or install-commit)
│     ├─ v002.vhdx                    # differencing child of v001 (edit-commit)
│     └─ session\                     # install/edit overlay while editing
│        ├─ edit.wb
│        └─ edit.wbj
├─ clients\
│  └─ 0007\                           # client id (zero-padded)
│     ├─ layer-win11-edu-v002.vhdx    # L1, parent = images\win11-edu\v002.vhdx
│     ├─ writeback.wb                 # L2 data (sparse file)
│     └─ writeback.wbj                # L2 journal
├─ tftp\                              # copied from assets\ipxe at startup if missing/outdated
│  ├─ undionly.kpxe
│  ├─ snponly.efi
│  └─ ipxe.efi
├─ db\ictd.sqlite3
├─ logs\ictd-server.2026-11-27.log
└─ tmp\
```

> [!IMPORTANT]
> `data_dir` should be on an **SSD/NVMe**. Antivirus real-time scanning must **exclude** `data_dir`. The installer adds a Defender exclusion.

---

## 8. Data Model (SQLite)

File: `crates/ictd-db/src/migrations/0001_init.sql`

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE schema_version (version INTEGER NOT NULL);

CREATE TABLE images (
    id                 INTEGER PRIMARY KEY,
    slug               TEXT NOT NULL UNIQUE,          -- e.g. win11-edu
    display_name       TEXT NOT NULL,
    firmware           TEXT NOT NULL CHECK (firmware IN ('bios','uefi')),  -- from partition table
    active_version_id  INTEGER REFERENCES image_versions(id),
    created_at         TEXT NOT NULL,
    notes              TEXT
);

CREATE TABLE image_versions (
    id                 INTEGER PRIMARY KEY,
    image_id           INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    version            INTEGER NOT NULL,              -- 1, 2, 3...
    file_path          TEXT NOT NULL,
    parent_version_id  INTEGER REFERENCES image_versions(id),
    data_write_guid    TEXT NOT NULL,                 -- VHDX header DataWriteGuid (chain validation)
    virtual_size       INTEGER NOT NULL,
    logical_sector     INTEGER NOT NULL,              -- must be 512 for MVP
    state              TEXT NOT NULL CHECK (state IN ('sealed','retired')),
    created_at         TEXT NOT NULL,
    comment            TEXT,
    UNIQUE (image_id, version)
);

CREATE TABLE image_sessions (                         -- install/edit sessions
    id                 INTEGER PRIMARY KEY,
    image_id           INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    kind               TEXT NOT NULL CHECK (kind IN ('install','edit')),
    base_version_id    INTEGER REFERENCES image_versions(id),   -- NULL for install
    client_id          INTEGER NOT NULL REFERENCES clients(id),
    overlay_path       TEXT NOT NULL,
    virtual_size       INTEGER NOT NULL,
    state              TEXT NOT NULL CHECK (state IN ('open','committing','committed','discarded')),
    created_at         TEXT NOT NULL
);

CREATE TABLE groups (
    id                 INTEGER PRIMARY KEY,
    name               TEXT NOT NULL UNIQUE,
    image_id           INTEGER REFERENCES images(id),
    default_mode       TEXT NOT NULL DEFAULT 'restore'
);

CREATE TABLE clients (
    id                 INTEGER PRIMARY KEY,
    mac                TEXT NOT NULL UNIQUE,          -- lowercase, hyphen form 52-54-00-12-34-56
    name               TEXT NOT NULL UNIQUE COLLATE NOCASE,
    group_id           INTEGER REFERENCES groups(id),
    image_id           INTEGER REFERENCES images(id), -- override; else group image; else default image
    mode               TEXT NOT NULL DEFAULT 'restore' CHECK (mode IN ('restore','persistent')),
    enabled            INTEGER NOT NULL DEFAULT 1,
    fixed_ip           TEXT,                          -- full DHCP mode
    firmware           TEXT,                          -- 'bios'|'uefi' last seen
    smbios_uuid        TEXT,
    manufacturer       TEXT,
    product            TEXT,
    serial             TEXT,
    layer_version_id   INTEGER REFERENCES image_versions(id),  -- L1 currently built against
    layer_path         TEXT,
    layer_name         TEXT,                          -- name injected into L1 (detects rename)
    agent_token        TEXT NOT NULL,                 -- random, written into L1 for agent auth
    created_at         TEXT NOT NULL,
    last_boot_at       TEXT,
    last_seen_at       TEXT,
    last_ip            TEXT,
    notes              TEXT
);

CREATE TABLE dhcp_leases (
    mac                TEXT PRIMARY KEY,
    ip                 TEXT NOT NULL UNIQUE,
    expires_at         TEXT NOT NULL
);

CREATE TABLE events (
    id                 INTEGER PRIMARY KEY,
    ts                 TEXT NOT NULL,
    level              TEXT NOT NULL,                 -- info|warn|error
    client_id          INTEGER REFERENCES clients(id) ON DELETE SET NULL,
    kind               TEXT NOT NULL,                 -- e.g. client.registered, iscsi.login
    message            TEXT NOT NULL
);
CREATE INDEX idx_events_ts ON events(ts);
```

**Runtime-only state (memory, not DB):** live iSCSI sessions, client status (`Offline/Pxe/Registering/Provisioning/BootingFirmware/BootingWindows/Online`), throughput counters, provisioning queue.

**Rule:** all timestamps are UTC, RFC 3339 strings.

---

## 9. Component Specifications

### 9.1 Network Interface Binding

- Enumerate adapters with `GetAdaptersAddresses` (IPv4 only for MVP). Show them in the GUI as `Name — IP/prefix — MAC — link speed`.
- The admin picks **one lab-facing interface**. Its IPv4 address becomes `server.bind_ip`.
- **The lab NIC must have a static IP.** Warn in the GUI if DHCP-assigned.
- Services bind as follows:

| Service | Bind | Notes |
|---------|------|-------|
| DHCP/Proxy | UDP `0.0.0.0:67`, filtered by receiving interface | See Windows quirk below |
| ProxyDHCP (BINL) | UDP `bind_ip:4011` | |
| TFTP | UDP `bind_ip:69` | One ephemeral socket per transfer |
| HTTP boot | TCP `bind_ip:8080` | |
| iSCSI | TCP `bind_ip:3260` | |
| Admin API | TCP `127.0.0.1:9180` | Never exposed to LAN |

> [!WARNING]
> **Windows broadcast quirk:** receiving broadcast DHCP on Windows works with a socket bound to `0.0.0.0:67`. Sending a broadcast reply from a `0.0.0.0` socket may leave through the wrong NIC on multi-homed servers. Spike task **P0.6** must confirm the approach: either (a) bind to `bind_ip:67` and check broadcast reception, or (b) receive on `0.0.0.0:67` and send replies from a second socket bound to `bind_ip` with `SO_BROADCAST`. Use `IP_PKTINFO` (`WSARecvMsg`) to learn which interface a packet arrived on, and ignore packets from other interfaces.

**Startup port checks:** if port 67 is taken (Windows DHCP Server role, Internet Connection Sharing `SharedAccess` service, another PXE tool) or 69 is taken (another TFTP server), log an error and show it in the GUI with a hint. Do not crash. The other services keep running.

### 9.2 DHCP and ProxyDHCP Server

#### 9.2.1 Modes

| Mode | When to use | Behavior |
|------|-------------|----------|
| `full` | Isolated lab switch with no other DHCP server | Hands out IPs from the pool, plus boot options. Fixed IP per registered client. |
| `proxy` | Lab is on the school network, the router already does DHCP | Never assigns IPs. Answers only PXE/iPXE clients with boot info (RFC 4578 + PXE spec). |
| `off` | An external DHCP server is already configured with options 66/67 | Nothing. |

#### 9.2.2 Packet codec (`packet.rs`, `options.rs`)

- Implement the BOOTP/DHCP header (RFC 2131): `op, htype, hlen, hops, xid, secs, flags, ciaddr, yiaddr, siaddr, giaddr, chaddr[16], sname[64], file[128]`, magic cookie `99.130.83.99`, then options (RFC 2132) ending with 255. Handle option overload (52) by ignoring it on input and never using it on output.
- Options to **parse**: 12 hostname, 50 requested IP, 53 message type, 54 server id, 55 parameter list, 57 max size, 60 vendor class, 61 client id, 77 user class, 93 client arch (RFC 4578), 94 client NDI, 97 client UUID, 175 (iPXE encapsulated, presence means iPXE).
- Options to **emit**: 1, 3, 6, 15, 51, 53, 54, 58, 59, 60 (`"PXEClient"`), 66, 67, 43 (PXE vendor-encapsulated), 97 (echo the UUID when present).
- Property tests: `decode(encode(p)) == p`.

#### 9.2.3 Client classification

```text
is_pxe   = option60 starts with "PXEClient"
is_ipxe  = option77 == "iPXE"  OR  option175 present
arch     = option93 (u16):  0x0000 → BIOS (x86 PC)
                            0x0006 → EFI IA32  (unsupported → log + ignore)
                            0x0007, 0x0009 → EFI x64
                            0x0010 → EFI x64 HTTP boot (future)
```

#### 9.2.4 Boot file selection

| Client | `file` field / option 67 |
|--------|--------------------------|
| PXE + BIOS | `undionly.kpxe` |
| PXE + EFI x64 | `snponly.efi` (per-client override `ipxe.efi` if a NIC does not work with SNP) |
| iPXE (any arch) | `http://<bind_ip>:8080/boot.ipxe` |

`siaddr` (next-server) = `bind_ip`. Also set option 66 = `bind_ip` as text, because some firmware reads only that.

#### 9.2.5 Full mode (state machine per RFC 2131)

- `DISCOVER` → choose an IP: the client's fixed IP if registered, else its existing lease, else the next free pool address. Answer with `OFFER`. Keep a tentative reservation for 60 s.
- `REQUEST` (selecting / renewing / rebinding) → check, then `ACK` or `NAK`. Store the lease in `dhcp_leases`.
- `RELEASE` / `DECLINE` → free the address (DECLINE marks it bad for 10 min).
- `INFORM` → `ACK` without yiaddr.
- Replies go to broadcast `255.255.255.255:68` when `ciaddr == 0` or the broadcast flag is set, otherwise unicast to `ciaddr:68`.
- For PXE clients add option 60 `PXEClient` and option 43 with sub-option 6 (`PXE_DISCOVERY_CONTROL`) = `0x08` (boot file in this offer, skip discovery), then `0xFF`.

#### 9.2.6 Proxy mode

- On port 67: only for `DISCOVER` with `PXEClient`, send an `OFFER` with `yiaddr = 0.0.0.0`, option 54 = `bind_ip`, option 60 `PXEClient`, option 43 (discovery control 0x08), option 97 echo, `siaddr`, `file`. Ignore all non-PXE packets **completely** (never NAK, never interfere with the school DHCP server).
- On port 4011: answer `REQUEST` from PXE clients with a unicast `ACK` that carries the same boot info.
- iPXE handles proxyDHCP natively. The embedded script also reads `proxydhcp/next-server` (see §9.4.3).

#### 9.2.7 Events

Emit `dhcp.discover`, `dhcp.offer`, `dhcp.ack` with MAC + arch. The ClientManager uses these to set status `Pxe` for known MACs.

### 9.3 TFTP Server

- Read-only (RFC 1350). `WRQ` → error code 2 "Access violation".
- Options: `blksize` (RFC 2348, clamp to `max_block_size`, default 512), `tsize` (RFC 2349), `timeout` (RFC 2349), `windowsize` (RFC 7440, clamp to `max_window_size`). Answer with `OACK` only for options the client requested.
- Root: `<data_dir>\tftp`. **Path safety:** normalize `\` and `/`, strip a leading `/`, reject `..`, absolute paths, drive letters and ADS (`:`). Look up files case-insensitively.
- Each transfer gets its own UDP socket on an ephemeral port bound to `bind_ip`. Retransmit after `timeout` (default 1 s), up to 5 retries.
- Block number rollover after 65535 wraps to 0 (files are small, but support it).
- Serve only from an in-memory cache of the 3 iPXE files (loaded at startup, reloaded when files change).

### 9.4 iPXE: Build, Embedded Script, Generated Scripts

#### 9.4.1 Build (`tools/ipxe/build.sh`, run in WSL Ubuntu or any Linux)

```bash
#!/usr/bin/env bash
set -euo pipefail
COMMIT=$(cat "$(dirname "$0")/IPXE_COMMIT")
WORK=$(mktemp -d)
git clone https://github.com/ipxe/ipxe.git "$WORK/ipxe"
cd "$WORK/ipxe" && git checkout "$COMMIT"
cp "$OLDPWD"/config/local/*.h src/config/local/
cd src
make -j"$(nproc)" bin/undionly.kpxe            EMBED="$OLDPWD/embed.ipxe"
make -j"$(nproc)" bin-x86_64-efi/snponly.efi   EMBED="$OLDPWD/embed.ipxe"
make -j"$(nproc)" bin-x86_64-efi/ipxe.efi      EMBED="$OLDPWD/embed.ipxe"
OUT="$OLDPWD/../../assets/ipxe"
cp bin/undionly.kpxe bin-x86_64-efi/snponly.efi bin-x86_64-efi/ipxe.efi "$OUT/"
echo "iPXE commit $COMMIT, built $(date -u +%FT%TZ)" > "$OUT/SOURCE.txt"
```

Packages needed: `build-essential git perl liblzma-dev mtools`.

#### 9.4.2 Build configuration (`tools/ipxe/config/local/general.h`)

```c
#define DOWNLOAD_PROTO_HTTP     /* HTTP downloads/scripts */
#define SANBOOT_PROTO_ISCSI     /* iSCSI sanboot/sanhook */
#define NVO_CMD                 /* set/show/clear/read commands (read = name prompt) */
#define PARAM_CMD               /* params/param */
#define SLEEP_CMD               /* sleep */
#define REBOOT_CMD              /* reboot */
#define POWEROFF_CMD            /* poweroff */
#define PING_CMD                /* diagnostics */
#define CONSOLE_CMD             /* console */
#undef  NET_PROTO_IPV6          /* IPv4 only for MVP, smaller/faster */
```

`branding.h`: set `PRODUCT_NAME "ICTDiskless"` and `PRODUCT_SHORT_NAME "ICTD"` (keep the iPXE attribution as the license requires).

#### 9.4.3 Embedded script (`tools/ipxe/embed.ipxe`)

```ipxe
#!ipxe
# ICTDiskless embedded boot script. Retries forever, never drops to shell silently.
set attempt:int32 0
:retry
inc attempt
echo ICTDiskless network boot (attempt ${attempt})
dhcp || goto fail
isset ${proxydhcp/next-server} && set ictd ${proxydhcp/next-server} || set ictd ${next-server}
isset ${ictd} || goto fail
chain --autofree http://${ictd}:8080/boot.ipxe?mac=${netX/mac:hexhyp}&ip=${netX/ip}&platform=${platform}&arch=${buildarch}&uuid=${uuid:uristring}&manufacturer=${manufacturer:uristring}&product=${product:uristring}&serial=${serial:uristring} || goto fail
:fail
echo Boot failed. Retrying in 5 seconds... (press Ctrl+B for iPXE shell)
sleep 5
goto retry
```

> [!NOTE]
> The embedded script has port `8080` baked in. Changing `http_boot_port` therefore means editing `embed.ipxe` and rebuilding iPXE. The server never patches the binary. Keep `8080` unless it conflicts on the server.

#### 9.4.4 Generated scripts (server → iPXE)

All scripts are rendered from templates in `crates/ictd-boot/src/templates/`. Every value inserted into a script **must be sanitized**: only `[A-Za-z0-9 ._:-]` for display text. Anything else is rejected or escaped. This prevents script injection through names.

**(a) Registration script** (unknown MAC, `registration = "prompt"`):

```ipxe
#!ipxe
:ask
echo
echo ==============================================
echo   ICTDiskless - New computer detected
echo   MAC : {{mac}}     IP : {{ip}}
echo ==============================================
echo Allowed: letters, digits, hyphen. Max 15 chars. Example: LAB1-PC01
echo -n Enter PC name: && read pcname
isset ${pcname} || goto ask
prompt --key y --timeout 0 Save name "${pcname}"? Press Y to confirm, any other key to retype && goto save || goto ask
:save
chain --autofree http://{{server}}:{{port}}/register.ipxe?mac={{mac}}&name=${pcname:uristring} || goto ask
```

**(b) Registration error** (invalid or duplicate name), returned by `/register.ipxe`:

```ipxe
#!ipxe
echo
echo ERROR: {{reason}}          # e.g. "Name LAB1-PC01 is already used by 52-54-00-aa-bb-cc"
echo
chain --autofree http://{{server}}:{{port}}/boot.ipxe?mac={{mac}}&ip={{ip}}
```

**(c) Wait / provisioning script:**

```ipxe
#!ipxe
echo Preparing {{name}} ... ({{progress}})
sleep 2
chain --autofree http://{{server}}:{{port}}/wait.ipxe?mac={{mac}}
```

**(d) Boot script** (client ready):

```ipxe
#!ipxe
echo Booting {{name}}  |  image {{image}} v{{version}}  |  mode {{mode}}
set initiator-iqn {{iqn_prefix}}:initiator.{{mac_raw}}
set san-filename                      # use the default boot loader
sanboot --no-describe-retry iscsi:{{server}}::::{{target_iqn}} || goto fail
:fail
echo SAN boot failed. Rebooting in 10 seconds...
sleep 10
reboot
```

Notes:
- Do **not** add `--no-describe`. iBFT must be created so Windows can continue the boot.
- Target IQN format: `{{iqn_prefix}}:client.{{id:04}}`. Install/edit sessions use `{{iqn_prefix}}:session.{{session_id}}`.

**(e) Install-mode script** (blank disk + boot the Windows installer from USB):

```ipxe
#!ipxe
echo INSTALL MODE for image {{image}}. The iSCSI disk will stay attached.
echo Make sure the Windows USB installer is the NEXT boot device.
set initiator-iqn {{iqn_prefix}}:initiator.{{mac_raw}}
set keep-san 1
sanhook --drive 0x80 iscsi:{{server}}::::{{target_iqn}} || goto fail
prompt --timeout 10000 Press any key or wait 10s to continue to the next boot device...
exit
:fail
echo sanhook failed
sleep 10
reboot
```

(`--drive 0x80` applies to BIOS. In UEFI the option is ignored and the SAN disk appears as an EFI block device.)

**(f) Disabled client / closed registration:**

```ipxe
#!ipxe
echo This computer ({{mac}}) is not allowed to boot from ICTDiskless.
echo Ask the lab administrator.
prompt --timeout 30000 Booting from local disk in 30s...
exit
```

#### 9.4.5 Name validation (server side, `ictd-common/client_name.rs`)

A name is valid when **all** of the following hold:
1. Trimmed length 1–15 characters (NetBIOS limit).
2. Characters only `A-Z a-z 0-9 -`.
3. It does not start or end with `-`.
4. It is not all digits.
5. It is not a reserved word (`LOCALHOST`, `ANONYMOUS`, `BATCH`, `BUILTIN`, `DIALUP`, `GATEWAY`, `GROUP`, `INTERACTIVE`, `INTERNET`, `NETWORK`, `NULL`, `SERVER`, `SERVICE`, `SYSTEM`, `USERS`, `WORLD`).
6. It is unique (case-insensitive) among clients.

The name is stored **uppercase**. Unit tests cover every rule.

#### 9.4.6 GPL compliance

iPXE is GPLv2. ICTDiskless only distributes iPXE **binaries** and talks to them over the network (no linking). We must: ship `assets/ipxe/SOURCE.txt` with the commit hash and the upstream URL, ship our `config/local/*.h` and `embed.ipxe`, and make the corresponding source available (link in `docs/user-guide.md`). ICTDiskless's own code may use any license.

### 9.5 HTTP Boot API

LAN-facing, bound to `bind_ip:http_boot_port`. Every response to iPXE is `Content-Type: text/plain` and starts with `#!ipxe`.

| Method & Path | Caller | Behavior |
|---------------|--------|----------|
| `GET /boot.ipxe?mac&ip&platform&arch&uuid&manufacturer&product&serial` | iPXE | Main entry. See the decision logic below. |
| `GET /register.ipxe?mac&name` | iPXE | Validate the name. On success create the client, enqueue provisioning, return the **wait** script. On failure return the **error** script. |
| `GET /wait.ipxe?mac` | iPXE | Provisioning done → **boot** script. In progress → **wait** script. Failed → error text + retry after 10 s. |
| `POST /agent/v1/heartbeat` | Agent | JSON `{client_id, token, hostname, ip, uptime_s, user}` → `{commands:[...]}` |
| `GET /health` | Monitoring | `200 OK` |

**`/boot.ipxe` decision logic:**

```text
parse + validate query (mac required, normalize to lowercase hyphen form)
client = db.find_by_mac(mac)
update runtime status → Pxe, record ip/platform/smbios

if an open image_session (install/edit) is bound to this client:
    → return install script (install, first boot) or boot script for the session target
if client is None:
    match config.clients.registration:
        "prompt" → return registration script
        "auto"   → create client with next auto name → provisioning → wait script
        "closed" → return disabled script
if !client.enabled → disabled script
image = resolve_image(client)                 # client override → group → default
if image is None → error "No image assigned" (retry 30 s)
if image.firmware != client.platform → error "Image is UEFI but this PC booted BIOS" (and the reverse)

ClientManager.prepare_boot(client):
    1. force-close any existing iSCSI sessions of this client (stale from previous boot)
    2. if mode == restore → delete + recreate L2 (empty)
    3. if L1 missing OR layer_version != image.active_version OR layer_name != client.name:
           enqueue provisioning → return wait script
    4. register target IQN → (client, device stack) in SessionRegistry, allowed initiator IP = query ip
→ return boot script
```

**Rate limiting:** at most 1 `/register.ipxe` per MAC per 2 s and 30 per minute globally. Return the error script when exceeded.

### 9.6 Storage Engine

#### 9.6.1 Core trait (`device.rs`)

```rust
pub trait BlockDevice: Send + Sync {
    /// Logical block size exposed over SCSI (MVP: always 512).
    fn logical_block_size(&self) -> u32;
    /// Physical block size hint (4096 typical).
    fn physical_block_size(&self) -> u32;
    /// Size of the virtual disk in bytes (multiple of logical_block_size).
    fn size(&self) -> u64;
    /// Read exactly buf.len() bytes at byte offset. Offset/len aligned to logical block size.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError>;
    /// Write exactly buf.len() bytes. Returns Err(ReadOnly) for read-only devices.
    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), StorageError>;
    /// Make previous writes durable (honored per device policy).
    fn flush(&self) -> Result<(), StorageError>;
    fn is_read_only(&self) -> bool;
}
```

Implementations:

| Type | Purpose |
|------|---------|
| `ZeroDevice { size }` | Lower layer for install mode. Reads return zeros. |
| `RawFileDevice` | Tests only (raw `.img`). |
| `VhdxDevice` | One VHDX file, read-only. Resolves NOT_PRESENT blocks through its parent `Arc<dyn BlockDevice>`. |
| `VhdxChain::open(path)` | Opens a VHDX, follows parent locators recursively, validates linkage, returns the top `Arc<VhdxDevice>`. |
| `OverlayDevice { lower, wb }` | L2. Read/write. Owns a `.wb` file. |

All files are opened with `FILE_SHARE_READ` and buffered IO (ADR-007). Reads use positional IO (`std::os::windows::fs::FileExt::seek_read`). Each file is opened **once** and shared through `Arc` across all clients, so the OS cache is shared too.

#### 9.6.2 VHDX reader (MS-VHDX v1)

Implement exactly per the MS-VHDX specification. Cross-check with QEMU's `block/vhdx.c`. Key structures:

| Offset | Structure | Notes |
|--------|-----------|-------|
| 0 | File Type Identifier | Signature `vhdxfile` (8 bytes) + creator (UTF-16). 64 KB region. |
| 64 KB | Header 1 (4 KB) | Signature `head`, CRC32C checksum (computed with the checksum field zeroed), `SequenceNumber u64`, `FileWriteGuid`, `DataWriteGuid`, `LogGuid`, `LogVersion u16`, `Version u16 (=1)`, `LogLength u32`, `LogOffset u64`. |
| 128 KB | Header 2 (4 KB) | Same layout. The **valid header with the higher sequence number** is current. |
| 192 KB | Region Table 1 (64 KB) | Signature `regi`, checksum, entry count, entries `{Guid, FileOffset u64, Length u32, Required u32}`. |
| 256 KB | Region Table 2 | Copy. |

Region GUIDs: **BAT** `2DC27766-F623-4200-9D64-115E9BFD4A08`, **Metadata** `8B7CA206-4790-4B9A-B8FE-575F050F886E`. An unknown region with `Required=1` → refuse to open.

Metadata table (signature `metadata`). Required items:

| Item | GUID | Content |
|------|------|---------|
| File Parameters | `CAA16737-FA36-4D43-B3B6-33F0AA44E76B` | `BlockSize u32`, flags: bit0 LeaveBlocksAllocated, bit1 **HasParent** |
| Virtual Disk Size | `2FA54224-CD1B-4876-B211-5DBED83BF4B8` | `u64` |
| Virtual Disk ID | `BECA12AB-B2E6-4523-93EF-C309E000C746` | GUID |
| Logical Sector Size | `8141BF1D-A96F-4709-BA47-F233A8FAAB5F` | `u32` (512 or 4096) |
| Physical Sector Size | `CDA348C7-445D-4471-9CC9-E9885251C556` | `u32` |
| Parent Locator | `A8D35F2D-B30B-454D-ABF7-D3D84834AB0C` | Only when HasParent. Locator type `B04AEFB7-D19E-4A81-B789-25B8E9445913`, key/value UTF-16LE pairs: `parent_linkage`, `parent_linkage2`, `relative_path`, `volume_path`, `absolute_win32_path`. |

BAT math:

```text
chunk_ratio        = (2^23 * logical_sector_size) / block_size
data_blocks        = ceil(virtual_disk_size / block_size)
payload BAT index  = block_index + floor(block_index / chunk_ratio)
bitmap BAT index   = chunk_index * (chunk_ratio + 1) + chunk_ratio     (differencing disks)
entry (u64)        : state = bits 0..2, file_offset_mb = bits 20..63
```

Payload states: `0 NOT_PRESENT`, `1 UNDEFINED`, `2 ZERO`, `3 UNMAPPED`, `6 FULLY_PRESENT`, `7 PARTIALLY_PRESENT`. Sector bitmap states: `0 NOT_PRESENT`, `6 PRESENT`.

Read resolution (per spec §2.5.1, verify each state against the spec text):
- **FULLY_PRESENT** → read from `file_offset_mb * 1 MiB + offset_in_block`.
- **PARTIALLY_PRESENT** (differencing only) → per logical sector, sector bitmap bit 1 → this file, bit 0 → parent. Coalesce runs of equal bits into large reads.
- **NOT_PRESENT** → parent if the disk has a parent, else zeros.
- **ZERO** → zeros.
- **UNDEFINED / UNMAPPED** → handle exactly as the spec says for dynamic vs differencing. Add a unit test per case.

Log: if `LogGuid != {0}` the file has a pending log. **MVP policy:** refuse to open as L0 and show "Image needs normalization". The ImageManager normalizes on import by opening the file read-write through virtdisk (attach + detach), which replays the log, then re-checks. (Optional later: implement log replay in memory.)

Parent resolution order: `relative_path` (relative to the child's directory) → `absolute_win32_path` → `volume_path`. Then **verify** the parent's `DataWriteGuid == parent_linkage` (or `parent_linkage2`). On a mismatch, refuse to open with error "Chain broken: parent was modified".

The whole BAT is loaded into memory at open (for a 127 GB disk with 32 MB blocks it is tiny). Sector bitmap blocks (1 MB each) are loaded lazily and cached per file.

**Acceptance test (critical):** for every fixture VHDX (dynamic, fixed, differencing with partial blocks, 2-level chain), the SHA-256 of the full virtual disk read through `VhdxChain` must equal the SHA-256 of the same disk attached read-only through virtdisk and read raw from `\\.\PhysicalDriveN` (`tools/dev/hash-disk.ps1`).

#### 9.6.3 VHDX writer (`writer.rs`, post-MVP Phase 7)

Used only offline to **create** new files (never to modify a file in place):
- `create_differencing(parent: &Path, out: &Path, blocks: impl Iterator<(offset, data)>)` for edit-commit.
- `create_dynamic(out: &Path, size, blocks)` for install-commit.

Layout written: file identifier → 2 headers (`LogGuid = 0`, log region 1 MB at 1 MB) → 2 region tables → metadata region at 2 MB (1 MB) → BAT at 3 MB (rounded up to 1 MB) → payload blocks (1 MB aligned) → sector bitmap blocks. Block size: 2 MB for differencing, 32 MB for dynamic. Fully covered blocks → FULLY_PRESENT. Partly covered blocks in a differencing disk → PARTIALLY_PRESENT + sector bitmap. A partly covered block in a dynamic disk is filled with zeros → FULLY_PRESENT.

Crash safety: write to `vNNN.vhdx.tmp`, `FlushFileBuffers`, then rename. After writing, **verify** by opening the new file both with our reader and with virtdisk (attach read-only) and comparing hashes of the changed regions.

#### 9.6.4 Writeback overlay (`.wb`, L2)

File format:

```text
Offset 0     : Header (4096 bytes)
               magic        "ICTDWB01" (8)
               version      u32 = 1
               cluster_size u32 = 4096
               virtual_size u64
               lower_id     [u8; 32]  SHA-256 of (layer file path + DataWriteGuid); mismatch → discard overlay
               created_utc  i64
               flags        u32 (bit0 = persistent)
Offset 4096  : Data region. Cluster i stored at 4096 + i * cluster_size.
               File is marked sparse (FSCTL_SET_SPARSE) so unwritten clusters use no disk space.
```

Journal `.wbj`: append-only records `{u64 first_cluster, u32 count}` describing clusters that became present, plus a periodic full-bitmap checkpoint (`.wbm`), after which the journal is truncated.

Runtime:
- In-memory **bitmap**, 1 bit per 4 KB cluster (127 GB disk → ~4 MB RAM per client).
- **Read:** split the request into runs of present/absent clusters. Present runs → read from `.wb`. Absent runs → `lower.read_at`.
- **Write:** fully covered clusters → write straight to `.wb`. Partially covered edge clusters (512-byte writes) → **read-modify-write**: if the cluster is absent, read the full cluster from lower, merge, write the full cluster. Guard RMW with a striped lock (`[Mutex<()>; 256]`, keyed by `cluster % 256`).
- After the data write, set the bitmap bits and append journal records.
- **flush():** restore mode → no-op (speed, data is disposable). Persistent / edit / install → `FlushFileBuffers(.wb)` then `FlushFileBuffers(.wbj)`.
- SCSI writes with FUA (Force Unit Access) behave like write + flush in persistent/edit/install modes.

Lifecycle:
- Restore mode: created empty at `prepare_boot`, deleted at the next `prepare_boot`. **Never deleted while a session for that client is alive.**
- Persistent / edit / install: the bitmap is rebuilt at open from `.wbm` + `.wbj`. If `lower_id` mismatches (the image changed), the overlay is discarded with a warning event.

> [!CAUTION]
> Never reset or delete a writeback while any iSCSI session for that client is connected. A short network blip makes Windows reconnect (session reinstatement) and it expects its data to still be there. Resets happen **only** in `prepare_boot`, which is triggered by a fresh `/boot.ipxe` request.

### 9.7 iSCSI Target

Implements RFC 7143 (iSCSI) with the subset needed for iPXE + the Windows boot initiator, plus SPC-4/SBC-3 SCSI commands for a single direct-access LUN.

#### 9.7.1 PDU codec (`pdu.rs`)

- 48-byte Basic Header Segment (BHS) + optional AHS (`TotalAHSLength * 4`) + optional header digest (4 bytes) + data segment (padded to 4 bytes) + optional data digest.
- `DataSegmentLength` is 24 bits.
- Opcodes, initiator side: `0x00 NOP-Out`, `0x01 SCSI Command`, `0x02 Task Mgmt`, `0x03 Login`, `0x04 Text`, `0x05 Data-Out`, `0x06 Logout`, `0x10 SNACK` (reject).
- Opcodes, target side: `0x20 NOP-In`, `0x21 SCSI Response`, `0x22 Task Mgmt Response`, `0x23 Login Response`, `0x24 Text Response`, `0x25 Data-In`, `0x26 Logout Response`, `0x31 R2T`, `0x32 Async`, `0x3F Reject`.
- The immediate bit (0x40) is masked off the opcode.
- Digests: **None** required. **CRC32C** optional (use the `crc32c` crate).
- Round-trip property tests for every PDU type.

#### 9.7.2 Login (`login.rs`, `params.rs`)

Stages: `CSG/NSG` = 0 Security, 1 LoginOperational, 3 FullFeature. The Transit (`T`) bit moves to NSG.

- Text keys are `key=value\0` pairs. Accumulate when the Continue (`C`) bit is set.
- Security stage: `AuthMethod`. MVP → `None` (CHAP later: `CHAP_A=5` MD5, `CHAP_I`, `CHAP_C`, `CHAP_N`, `CHAP_R`).
- Required response keys in the first Login Response of a **Normal** session: `TargetPortalGroupTag=1`.
- Negotiation results (target side):

| Key | Our value / rule |
|-----|------------------|
| `HeaderDigest`, `DataDigest` | First of the initiator's list that we support (`None`, `CRC32C`) |
| `MaxConnections` | `1` |
| `InitialR2T` | `Yes` (result is OR) |
| `ImmediateData` | `Yes` (result is AND) |
| `MaxRecvDataSegmentLength` | Declarative. Send ours (config). Store the initiator's value as the max Data-In segment we send. |
| `MaxBurstLength` | min(theirs, config) |
| `FirstBurstLength` | min(theirs, config, MaxBurstLength) |
| `DefaultTime2Wait` | max(theirs, 2) |
| `DefaultTime2Retain` | min(theirs, 20) |
| `MaxOutstandingR2T` | `1` |
| `DataPDUInOrder`, `DataSequenceInOrder` | `Yes` |
| `ErrorRecoveryLevel` | `0` |
| `IFMarker`, `OFMarker` | `No` |
| `TargetAlias` | client name (informational) |
| Unknown keys (e.g. `X-...`) | `key=NotUnderstood` |

- **SessionType=Discovery:** allow `SendTargets=All` in a Text request. Reply only with targets whose allowed initiator IP matches the connection source: `TargetName=<iqn>\0TargetAddress=<bind_ip>:3260,1\0`.
- **SessionType=Normal:** `TargetName` must be in the SessionRegistry **and** the source IP must equal the registered client IP (ADR-012). Otherwise send Login Response status `0x02 0x03` (Not found) or `0x02 0x01` (Authorization failure).
- TSIH (Target Session Identifying Handle): assign a non-zero u16 in the final login response.
- **Session reinstatement:** a new login for the same target from the same initiator name closes older sessions of that target. This is the normal path when Windows takes over from iPXE: iPXE's connection is left stale and Windows logs in fresh.

#### 9.7.3 Full-feature phase (`session.rs`, `connection.rs`)

- Track `ExpCmdSN`, `MaxCmdSN` (window = `ExpCmdSN + 31`), `StatSN` per connection, and `ExpStatSN` from the initiator.
- MVP processes commands **in order, one at a time** per connection. Read the next PDU while IO runs (pipelining) in Phase 9.
- **READ:** read from the device in chunks of `min(MaxRecvDataSegmentLength_initiator, 256 KB)`. Send Data-In PDUs with increasing `DataSN` and `BufferOffset`. Set the `F` + `S` bits and the status in the **last** Data-In (phase collapse), so no separate SCSI Response is needed.
- **WRITE:** take immediate data from the command PDU (up to FirstBurstLength). If more is needed, send **R2T** (Ready To Transfer) for the rest, in pieces of up to MaxBurstLength. Collect Data-Out until `F`. Write to the device. Send the SCSI Response.
- **NOP-Out** with ITT ≠ 0xFFFFFFFF → NOP-In echo. Send our own NOP-In ping (TTT ≠ 0xFFFFFFFF) every `nop_interval_secs`. No answer within `session_timeout_secs` → close.
- **Task Management:** ABORT TASK / LUN RESET / TARGET WARM RESET → respond "Function complete" (commands are processed synchronously, so there is nothing to abort). Others → "Function not supported".
- **Logout** → Logout Response (success), then close.
- **SNACK** → Reject (ERL 0).

#### 9.7.4 SCSI commands (`scsi/`)

One LUN (0). Unsupported opcode → `CHECK CONDITION`, sense key `ILLEGAL REQUEST (0x05)`, ASC/ASCQ `0x20/0x00`. Fixed-format sense (response code `0x70`). The sense data is sent in the SCSI Response data segment, prefixed by a 2-byte SenseLength.

| Opcode | Command | Implementation |
|--------|---------|----------------|
| `0x00` | TEST UNIT READY | GOOD |
| `0x03` | REQUEST SENSE | Return "no sense" (we use autosense) |
| `0x12` | INQUIRY | Standard data: peripheral type 0, version `0x06` (SPC-4), response format 2, vendor `ICTD    `, product `DisklessDisk    `, revision `0001`. EVPD pages: `0x00` (supported list), `0x80` (unit serial = `ICTD-<client id>-<session>`), `0x83` (device identification: NAA-6 designator derived from client id + image version, so it is **unique per client**), `0xB0` block limits (max transfer length), `0xB1` (rotation rate = 1 → non-rotating, so Windows treats it as an SSD). Unknown page → ILLEGAL REQUEST `0x24/0x00`. |
| `0x1A` / `0x5A` | MODE SENSE (6/10) | Header (WP bit = read-only state, DPOFUA bit set). Pages `0x08` Caching (WCE = 1), `0x0A` Control, `0x3F` all. |
| `0x15` / `0x55` | MODE SELECT (6/10) | Accept and ignore |
| `0x1B` | START STOP UNIT | GOOD |
| `0x1E` | PREVENT ALLOW MEDIUM REMOVAL | GOOD |
| `0x25` | READ CAPACITY (10) | Last LBA (or `0xFFFFFFFF` if > 2 TB), block size 512 |
| `0x9E/0x10` | READ CAPACITY (16) | Last LBA u64, block size, `LOGICAL BLOCKS PER PHYSICAL BLOCK EXPONENT = log2(phys/logical)` (3 for 4K), LBPME = 0 |
| `0x28` / `0x88` | READ (10/16) | Range check → `0x21/0x00` LBA out of range |
| `0x2A` / `0x8A` | WRITE (10/16) | Honors FUA (bit 3 of byte 1) |
| `0x2F` / `0x8F` | VERIFY (10/16) | GOOD (no compare) |
| `0x35` / `0x91` | SYNCHRONIZE CACHE (10/16) | `device.flush()` |
| `0xA0` | REPORT LUNS | One LUN, 0 |
| `0x5E/0x5F` | PERSISTENT RESERVE IN/OUT | ILLEGAL REQUEST (not supported) |
| `0x42` | UNMAP | Not advertised (no `0xB2` page). If received → ILLEGAL REQUEST. |

A write to a read-only device → sense `DATA PROTECT (0x07)`, `0x27/0x00`.

#### 9.7.5 SessionRegistry (`ictd-core/sessions.rs`)

```rust
struct TargetEntry {
    iqn: String,
    client_id: Option<i64>,           // None for some install sessions
    allowed_ip: Ipv4Addr,
    device: Arc<dyn BlockDevice>,     // OverlayDevice(L2) → VhdxDevice(L1) → VhdxChain(L0)
    kind: TargetKind,                 // Client | Install | Edit
}
struct LiveSession { tsih: u16, target: String, initiator: String, peer: SocketAddr,
                     started: Instant, login_seq: u32, bytes_read: AtomicU64, bytes_written: AtomicU64 }
```

- `login_seq` = 1 → status `BootingFirmware` (iPXE). `login_seq` ≥ 2 within the same boot → `BootingWindows`.
- All sessions closed + no agent heartbeat for 30 s → `Offline`.

### 9.8 Provisioner and Hostname Injection

Runs in a **single worker** (serialized queue). Input: `ProvisionJob { client_id }`. Steps:

1. Load the client + resolved image active version (`vN.vhdx`).
2. Make sure no live session uses the old L1 (if one does → fail the job with "client is running").
3. Delete the old L1 if present. Create the new L1:
   `CreateVirtualDisk(VIRTUAL_STORAGE_TYPE{DeviceId=VHDX, VendorId=MICROSOFT}, path=clients\<id>\layer-<slug>-v<N>.vhdx, CREATE_VIRTUAL_DISK_VERSION_2 { ParentPath = vN.vhdx, BlockSizeInBytes = 0 (default) })`.
4. Attach: `AttachVirtualDisk(handle, flags = ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER)` (not permanent; the handle stays open until detach).
5. `GetVirtualDiskPhysicalPath` → `\\.\PhysicalDriveN`. If the disk is **offline** (SAN policy), bring it online with `IOCTL_DISK_SET_DISK_ATTRIBUTES` (clear `DISK_ATTRIBUTE_OFFLINE` and `DISK_ATTRIBUTE_READ_ONLY`, non-persistent), then `IOCTL_DISK_UPDATE_PROPERTIES`.
6. Wait for the volumes (poll up to 15 s): `FindFirstVolumeW/FindNextVolumeW` → for each volume, `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` → keep volumes on disk N → pick the one where `\\?\Volume{GUID}\Windows\System32\config\SYSTEM` exists.
7. **Inject the hostname:**
   - `RegLoadAppKeyW(<vol>\Windows\System32\config\SYSTEM, &hkey, KEY_ALL_ACCESS, 0, 0)`.
   - Read `Select\Current` (DWORD n) → control set `ControlSet%03d` (offline hives have no `CurrentControlSet` link).
   - Set `ControlSet00n\Control\ComputerName\ComputerName\ComputerName` = NAME (REG_SZ).
   - Set `ControlSet00n\Services\Tcpip\Parameters\Hostname` = NAME and `NV Hostname` = NAME (REG_SZ).
   - `RegFlushKey`, `RegCloseKey` (unloads the app hive).
8. **Write client identity for the agent:** `<vol>\ProgramData\ICTDiskless\client.json` =
   `{"server":"192.168.100.1","port":8080,"client_id":7,"name":"LAB1-PC01","token":"<agent_token>"}`.
9. Detach: `DetachVirtualDisk`, close the handle.
10. Update DB: `layer_version_id`, `layer_path`, `layer_name = NAME`. Emit `client.provisioned`.
11. Open L1 via our `VhdxChain` (it must be clean, `LogGuid = 0`. If not, see §9.6.2 policy) and cache the handle for serving.

Timing target: < 5 s per client. **"Prepare all clients"** (after an image commit) runs the queue for every client in the background, so lab boots are not delayed.

Errors: every step has a typed error (`ProvisionError::{CreateVhd, Attach, NoWindowsVolume, HiveLoad, HiveWrite, Detach, ...}`). Always detach in a `Drop` guard, even on error.

> [!IMPORTANT]
> Spike task **P0.5** must confirm: (a) host Windows does not modify the parent `vN.vhdx` while a child is attached (compare SHA-256 before/after); (b) the L1 file is left with `LogGuid = 0` after a clean detach; (c) `RegLoadAppKeyW` works on the mounted hive and the change survives detach; (d) attach/online behavior under the default SAN policy on Windows 10/11 Pro and Server.

### 9.9 Client Lifecycle and State Machine

```mermaid
stateDiagram-v2
    [*] --> Unknown
    Unknown --> Registering: boot.ipxe (MAC unknown)
    Registering --> Provisioning: valid name submitted
    Registering --> Registering: invalid / duplicate name
    Offline --> Pxe: DHCP / boot.ipxe seen
    Pxe --> Provisioning: L1 outdated or missing
    Pxe --> BootingFirmware: L1 ready, iSCSI login 1 (iPXE)
    Provisioning --> BootingFirmware: provisioning done, iSCSI login 1
    Provisioning --> Error: provisioning failed
    BootingFirmware --> BootingWindows: iSCSI login 2 (Windows initiator)
    BootingWindows --> Online: agent heartbeat
    BootingWindows --> Offline: sessions closed 30s
    Online --> Offline: sessions closed and no heartbeat 30s
    Error --> Pxe: next boot.ipxe
```

Without the agent, `BootingWindows` is shown as **"Running (no agent)"** after 60 s with an active session.

### 9.10 Image Management

#### 9.10.1 Import (MVP)

Input: path to a `.vhdx` + display name.

1. Parse with our reader: version 1, `LogGuid == 0` (else normalize via virtdisk), logical sector size == 512 (else reject: "4Kn images are not supported in MVP"), no parent (or import the whole chain, post-MVP).
2. Detect firmware from the partition table read through the engine: GPT (protective MBR type `0xEE`) → `uefi`, MBR → `bios`.
3. Copy (or move, user's choice) to `images\<slug>\v001.vhdx`, showing progress. Set the file read-only attribute.
4. **Validate** (mount read-only through virtdisk, load the hive read-only):
   - `Services\msiscsi\Start == 0` → iSCSI boot capable (**error** if not: "Image is not prepared for iSCSI boot. See §10").
   - `Control\Session Manager\Power\HiberbootEnabled == 0` and no `hiberfil.sys` → **error** if fast startup/hibernate is on (it would bypass the injected hostname).
   - Pagefile on the system drive → warning.
   - `ictd-agent` service present → info/warning.
5. Insert the `images` + `image_versions` rows, set active = v001.

#### 9.10.2 Versions, activation, retire

- `active_version_id` decides what **new boots** get. Running clients keep their current chain until reboot.
- Activating a version marks every client's L1 as outdated → background "prepare all clients".
- A version can be **retired** only if no client layer and no open session references it, and it is not a parent of a non-retired version.
- **Consolidate** (post-MVP): flatten a chain longer than 8 into a new base `vNNN.vhdx` using the writer.

#### 9.10.3 Edit mode (super client) — Phase 7

```mermaid
flowchart LR
    A["Admin: Start edit on image X with client C"] --> B["Create overlay edit.wb on top of active vN (no L1, persistent)"]
    B --> C["Client C boots: target session.ID → overlay"]
    C --> D["Admin installs software, reboots as needed"]
    D --> E["Client C shut down (no live sessions)"]
    E --> F{"Commit or Discard"}
    F -->|Commit| G["Writer: create v(N+1).vhdx diff of vN from overlay"]
    G --> H["Verify, seal, optional activate"]
    H --> I["Prepare all clients in background"]
    F -->|Discard| J["Delete overlay"]
```

- During editing the client boots with the **master's own hostname** (no L1).
- The admin should run `ictd-prep.ps1 -Finalize` before the final shutdown (§10.4).
- Only one open session per image.

#### 9.10.4 Install mode — Phase 7

Same as edit mode, but the lower layer is `ZeroDevice(size)` (default 80 GB, chosen by the admin). The first boot returns the **install-mode** script (`sanhook` + `exit` to the USB installer). Later boots return the normal boot script for the session target. Commit → `create_dynamic` → `v001.vhdx`.

### 9.11 Admin REST API

Bound to `127.0.0.1:9180`. Every request needs the header `Authorization: Bearer <admin.token>`. JSON in and out. Errors use `{ "error": { "code": "NAME_TAKEN", "message": "..." } }`.

| Method | Path | Purpose |
|--------|------|---------|
| GET | `/api/v1/status` | Service states (DHCP/TFTP/HTTP/iSCSI: running/error + message), version, uptime, counts |
| GET | `/api/v1/clients` | All clients + runtime status, IP, image/version, mode, throughput |
| POST | `/api/v1/clients` | Pre-register `{mac, name, image_id?, mode?}` |
| PATCH | `/api/v1/clients/{id}` | `{name?, mode?, image_id?, group_id?, enabled?, notes?}`. A rename marks L1 outdated. |
| DELETE | `/api/v1/clients/{id}` | Only when offline. Deletes L1 + L2. |
| POST | `/api/v1/clients/{id}/actions/{action}` | `reset-writeback`, `reprovision`, `wake`, `reboot`, `shutdown`, `message` (body `{text}`) |
| GET | `/api/v1/images` | Images + versions + sessions |
| POST | `/api/v1/images/import` | `{path, display_name, slug, move:bool}` → job id |
| POST | `/api/v1/images/{id}/versions/{vid}/activate` | |
| POST | `/api/v1/images/{id}/prepare-clients` | Background re-provision of all clients |
| POST | `/api/v1/images/{id}/sessions` | `{kind: install\|edit, client_id, size_gb?}` |
| POST | `/api/v1/images/{id}/sessions/{sid}/commit` | `{comment, activate:bool}` → job id |
| POST | `/api/v1/images/{id}/sessions/{sid}/discard` | |
| GET | `/api/v1/jobs/{id}` | Progress of long operations `{state, percent, message}` |
| GET | `/api/v1/events?after_id=&limit=` | Event log polling |
| GET/PUT | `/api/v1/settings` | Read / update config (validated, written atomically). Some changes need a service restart, and the response says so. |
| GET | `/api/v1/network/interfaces` | NIC list for binding |
| GET | `/api/v1/groups`, POST, PATCH, DELETE | Groups (post-MVP) |

DTOs live in `ictd-api/src/dto.rs` and are shared with `ictd-console`, so the two cannot drift apart.

### 9.12 Admin Console GUI

`ictd-console.exe` (egui). It reads `admin.token` from ProgramData (requires running as admin; it relaunches itself elevated via `ShellExecuteW "runas"` if needed). It polls `/status`, `/clients` and `/events` every 1 s on a background thread.

| View | Content | Actions |
|------|---------|---------|
| **Dashboard** | Service status lights (green/red + error text), clients Online / Booting / Offline / Total, total read/write MB/s (sparkline), last 20 events | Start/stop services (restart service) |
| **Clients** | Table: status dot, **Name**, MAC, IP, Image vX, Mode, Writeback size, Read/Write MB/s, Uptime, Last seen. Filter box, multi-select. | Rename, change mode, change image, enable/disable, reset writeback, re-provision, Wake, Reboot, Shutdown, Message, Delete, Pre-register, CSV export |
| **Images** | Images with version tree (v001 → v002 → v003, active marked), size, firmware, clients using each version, open sessions | Import VHDX (file picker + progress), Activate version, Prepare clients, Start edit / install session (pick client), Commit (comment) / Discard, Retire, Open folder |
| **Network** | NIC picker, DHCP mode (off/proxy/full) + pool fields, ports, **port conflict check** button, firewall rule status + "Fix" button | Save (restarts services) |
| **Settings** | Registration mode, auto-name pattern, default mode, allow rename at boot, data dir (read-only after setup), log level | Save |
| **Logs** | Live event list, level filter, client filter, "open log folder" | |

**First-run wizard:** (1) choose data dir → (2) choose lab NIC → (3) choose DHCP mode (help text explains the topologies from §11) → (4) import the first image → done.

### 9.13 Client Agent

`ictd-agent.exe`, a Windows service installed **inside the master** (by `ictd-prep.ps1`).

- Reads `C:\ProgramData\ICTDiskless\client.json` (written by the provisioner into L1). Missing file → the agent idles (this is a master in edit mode).
- Every 15 s: `POST /agent/v1/heartbeat` `{client_id, token, hostname, ip, uptime_s, user}`. The response carries pending commands.
- Commands: `shutdown`, `reboot` (`InitiateSystemShutdownExW`), `message` (`WTSSendMessageW` to the active console session), `logoff`.
- Hostname check: if the actual name ≠ `client.json.name` → report `hostname_mismatch` (shown as a warning in the GUI).
- Server-side: tokens are checked against `clients.agent_token`. Commands are queued in memory per client, with a TTL of 5 minutes.

### 9.14 Windows Service, Installer, Firewall

`ictd-server.exe` CLI (clap):

```text
ictd-server run                 # console mode (development), Ctrl+C to stop
ictd-server service             # entry point used by the SCM (do not run by hand)
ictd-server install-service     # registers "ICTDiskless" service, LocalSystem, auto-start (delayed)
ictd-server uninstall-service
ictd-server firewall --add|--remove
ictd-server check               # self-diagnostics: ports free, NIC config, data dir, SAN policy
```

- Service name `ICTDiskless`, display name "ICTDiskless Server". Recovery: restart on failure (1st/2nd/3rd).
- Graceful stop: there is no safe way to stop while clients run, because stopping the server removes their disks. The GUI must warn: "N clients are running and will crash". On stop: refuse new boots, flush persistent/edit overlays and journals, close sessions, exit.
- **Firewall rules** (inbound, profile Private+Domain, program = ictd-server.exe): UDP 67, 69, 4011; TCP 8080, 3260. Created through the `INetFwPolicy2` COM API or `netsh advfirewall` as fallback.
- **Installer** (Inno Setup): installs to `C:\Program Files\ICTDiskless\`, installs + starts the service, adds firewall rules, adds a Defender exclusion for the data dir (`Add-MpPreference -ExclusionPath`), adds a Start Menu shortcut for the console, and sets `powercfg` so the server never sleeps.

---

## 10. Creating the Master VHDX

The master must be **prepared for iSCSI boot** on the **same kind of hardware** (especially the same NIC) as the lab PCs. Create it once, then you can copy (`"bring"`) the resulting `.vhdx` to any lab with the same hardware and import it.

### 10.1 Choose Windows edition and firmware

- **Windows 11 Education / Pro** or **Windows 11 IoT Enterprise LTSC** (long support, fewer updates). Windows 10 consumer editions are end-of-life (Oct 2025); use Windows 10 only as an LTSC edition.
- Licensing: every client still needs a valid Windows license (schools usually use volume licensing + KMS activation). Check with your Microsoft licensing partner. This plan is not legal advice.
- Firmware: **UEFI (recommended)** → GPT image. **Legacy BIOS** → MBR image. All lab PCs that use an image must boot in the same firmware mode. **Disable Secure Boot** on clients (ADR-013).
- Windows 11 on lab PCs without TPM 2.0 needs the usual setup bypass. Document per school.

### 10.2 Method A — Install directly over iSCSI (RECOMMENDED, needs Phase 7 install mode)

1. In the console: **Images → New install session**, size 80–120 GB, choose the reference PC (an already registered client of the target hardware model).
2. Plug a **Windows USB installer** into the reference PC. Set the boot order: Network first, USB second (or use the one-time boot menu after iPXE exits).
3. Boot the PC. iPXE hooks the blank iSCSI disk and exits, then the PC boots the USB installer.
4. Windows Setup sees the iSCSI disk as a local disk. Install onto it (delete/create partitions as usual). Setup configures iSCSI boot automatically (`msiscsi` boot-start, NIC driver boot-critical).
5. Setup reboots → PXE → iPXE → the server serves the same session disk → Windows finishes setup → OOBE (create a local admin account).
6. Install the lab NIC/chipset drivers, applications and settings. Run `ictd-prep.ps1` (§10.4).
7. Shut down. In the console: **Commit** → `v001.vhdx` → **Activate**.
8. To "bring" the image to another lab: copy `images\<slug>\v001.vhdx` (plus any later versions, or a consolidated file) and import it there.

### 10.3 Method B — Convert an existing installation (ADVANCED / EXPERIMENTAL)

Used before install mode exists (Phase 0–5 testing), or to convert an existing reference PC:

1. Install Windows normally on a reference PC's **local disk** (same hardware as the lab).
2. Install drivers + software. Run `ictd-prep.ps1 -EnableIscsiBoot`, which:
   - sets `HKLM\SYSTEM\CurrentControlSet\Services\msiscsi\Start = 0`,
   - finds the active wired NIC's driver service (via `Win32_NetworkAdapter` → `ServiceName`) and sets its `Start = 0` (boot),
   - disables NIC power saving (§10.4).
3. Capture the disk to VHDX with **Sysinternals Disk2vhd** (check "Use VHDX", uncheck "Use Volume Shadow Copy" only if it causes issues).
4. Import the VHDX into ICTDiskless.

> [!WARNING]
> Method B depends on community-documented registry changes and may fail on some NICs (BSOD `INACCESSIBLE_BOOT_DEVICE`). Phase 0 validates it on the real lab hardware. If it fails, use Method A, or for early testing use a Linux iSCSI target (targetcli) with the iPXE `sanhook` install flow to produce the first master.

### 10.4 Image preparation script (`tools/image-prep/ictd-prep.ps1`)

Run as Administrator **inside the master** (edit session or reference PC), then shut down.

| Step | Command / registry | Why |
|------|--------------------|-----|
| Disable hibernation + Fast Startup | `powercfg /h off`; `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Power\HiberbootEnabled = 0` | Fast Startup resumes an old kernel state, which skips the hostname and corrupts per-client state. **Required.** |
| Pagefile | Disable (`AutomaticManagedPagefile = False`, delete pagefile settings), or small fixed size | Paging over the network is slow and fills the writeback. Lab PCs should have ≥ 8 GB RAM. |
| Disable System Restore | `Disable-ComputerRestore -Drive C:\` | Wastes writeback. |
| Disable scheduled defrag/optimize | `schtasks /Change /TN "\Microsoft\Windows\Defrag\ScheduledDefrag" /Disable` | Huge useless writes. |
| NIC power management off | `Get-NetAdapter -Physical \| Disable-NetAdapterPowerManagement`; set `PnPCapabilities = 24` on the NIC class instance | If the NIC sleeps, Windows loses its disk → BSOD. **Required.** |
| Disable Energy-Efficient Ethernet / Green Ethernet | `Set-NetAdapterAdvancedProperty` (`*EEE` = 0 if present) | Avoids link drops. |
| Boot recovery | `bcdedit /set {default} recoveryenabled No`; `bcdedit /set {default} bootstatuspolicy IgnoreAllFailures` | Stops the "Automatic Repair" loop after unclean shutdowns. |
| Windows Update | Policy: notify only / disabled (restore mode discards updates anyway). Update only in edit mode. | Stops update storms at every boot. |
| iSCSI timeouts | `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4D36E97B-E325-11CE-BFC1-08002BE10318}\<iSCSI instance>\Parameters\MaxRequestHoldTime = 120`, `LinkDownTime = 30` | Survives short network or server hiccups. |
| Defender | Optional: lower scanning on boot; keep signatures updated in edit mode | Boot speed. |
| Install agent | Copy `ictd-agent.exe` to `C:\Program Files\ICTDiskless\`, `sc create ICTDisklessAgent ... start= auto` | Online status + remote control. |
| Cleanup (`-Finalize`) | Clear temp, event logs, `ipconfig /flushdns`, remove `C:\ProgramData\ICTDiskless\client.json` | Clean master. |

### 10.5 Hardware compatibility rules

- **Best:** every lab PC is the same model (same NIC and chipset).
- Different models with the **same NIC chip**: usually works.
- Different NICs: the master must contain each NIC driver marked boot-critical. Create a separate image per hardware model for the MVP.
- Realtek NICs: use the vendor driver, not the Windows Update generic one, and turn off "Green Ethernet". Test early (Phase 0).

### 10.6 Domain join (post-MVP notes)

The MVP targets **workgroup** labs. For Active Directory: join each client once in persistent mode, or use an L1-persisted join. Set the policy "Domain member: Disable machine account password changes" = Enabled. Otherwise the 30-day password rotation is lost in restore mode and the domain trust breaks. This is documented, not automated, in the MVP.

---

## 11. Deployment: Network Topology and Hardware Sizing

### 11.1 Topologies

```mermaid
flowchart TB
    subgraph T1["Topology 1: Isolated lab (dhcp.mode = full)"]
        S1["Server NIC1 → school LAN (internet)"]
        S1b["Server NIC2 192.168.100.1 → Lab switch"]
        SW1["Lab switch"] --- C1["Lab PCs"]
        S1b --- SW1
    end
    subgraph T2["Topology 2: Shared school network (dhcp.mode = proxy)"]
        R2["School router / DHCP server"] --- SW2["Switch"]
        SW2 --- S2["Server (static IP)"]
        SW2 --- C2["Lab PCs"]
    end
```

- **Topology 1:** the server gives IPs. For internet access on clients, either set `router` to a school gateway reachable on the lab switch, or enable routing/NAT on the server (out of scope; document Windows "Internet Connection Sharing" conflicts with port 67, so do **not** use ICS).
- **Topology 2:** the school DHCP must not already send PXE options 66/67 to the lab PCs (or set them to point to our server and use `mode = off`). Use **long DHCP leases (≥ 1 day)** or reservations, because if a client's IP changes while Windows is running from iSCSI, Windows loses its disk.

### 11.2 Switch requirements

- Gigabit to every client, **10 GbE uplink to the server** for labs with more than about 20 PCs.
- Enable **PortFast / edge port** on client ports. Spanning-tree delays cause PXE timeouts.
- Disable "Green Ethernet / EEE" on the switch if clients see link drops.
- Use unmanaged switches only in small labs.

### 11.3 Server sizing

| Lab size | CPU | RAM | Storage | Network |
|----------|-----|-----|---------|---------|
| ≤ 20 PCs | 4 cores | 16 GB | 1 × SATA SSD 500 GB | 1 GbE (2 × teamed better) |
| 20–40 PCs | 6–8 cores | 32 GB | NVMe 1 TB (images + writeback) | 10 GbE |
| 40–80 PCs | 8+ cores | 64 GB | 2 × NVMe (images on one, writeback on the other) | 10 GbE, or 2 × 10 GbE |

RAM matters for the OS file cache: the hot part of the master (about 3–6 GB for a Windows boot) stays in RAM and serves every client.

**Client requirements:** PXE-capable wired NIC (gigabit), ≥ 8 GB RAM (Windows 11), Secure Boot disabled, Network boot first in the boot order.

---

## 12. Security Model

| Threat | Mitigation |
|--------|------------|
| Student damages Windows | Restore mode: every reboot is clean. The master is immutable. |
| Student renames the PC at the prompt | The prompt appears only for **unknown** MACs. `allow_rename_at_boot = false` by default. Renames happen from the console only. |
| Rogue device connects to another client's iSCSI disk | The target only accepts the registered IP for that client (ADR-012). CHAP in Phase 9. Isolated lab network recommended. |
| Rogue device floods registration | Rate limiting, `registration = "closed"` option, events logged. |
| Script injection through the name | Strict name validation and template sanitization (§9.4.4–9.4.5). |
| Admin API abuse from the LAN | Bound to `127.0.0.1` only, Bearer token with an admin-only file ACL. |
| Agent spoofing | Per-client random token, stored in L1 and in the DB. |
| ProxyDHCP disturbing the school network | Proxy mode never assigns IPs and never answers non-PXE packets. |
| Data loss on power failure | Restore mode: nothing to lose. Persistent/edit: journal + flush on SYNCHRONIZE CACHE/FUA. Image files are written via temp file + rename. |

---

## 13. Performance Design and Targets

### 13.1 Targets (validated in Phase 9)

| Metric | Target |
|--------|--------|
| Single client sequential read (1 GbE) | ≥ 100 MB/s |
| Server aggregate read (10 GbE, warm cache) | ≥ 900 MB/s |
| 30 clients cold boot to desktop simultaneously (10 GbE, NVMe) | < 3 min |
| Single client boot to login screen (warm) | < 60 s |
| Provisioning (L1 create + inject) | < 5 s per client |
| Time from power-on to name prompt | < 15 s |

### 13.2 Techniques (in order of priority)

1. **OS file cache** for L0 (ADR-007): buffered reads, one shared file handle per VHDX.
2. **Large Data-In PDUs** (up to the initiator's MaxRecvDataSegmentLength) and phase-collapsed status.
3. **Coalesced reads** across sector-bitmap runs and overlay runs.
4. **TCP tuning:** `TCP_NODELAY` on iSCSI sockets, socket send buffer 1–4 MB.
5. **Pipelining** (Phase 9): read the next PDU while IO runs. Allow out-of-order completion for different ITTs.
6. **App-level cache** (Phase 9, only if measurements show a need): sharded LRU of 64 KB chunks keyed by (file id, chunk), with read-ahead on sequential patterns.
7. **Writeback on NVMe**, separate from the images when there are many clients.
8. Optional (future): use the **client's local disk as write cache** (like CCBoot "local writeback").

### 13.3 Observability

- Per-session counters (bytes, IOPS, latency histogram) exposed in `/api/v1/clients`.
- `tracing` spans per iSCSI command at `trace` level (off by default).
- `ictd-server check` prints NIC speed and duplex, plus disk free space.

---

## 14. Testing Strategy

### 14.1 Unit tests (every crate, `cargo test`)

| Area | Tests |
|------|-------|
| DHCP | Encode/decode round trip (proptest), classification (PXE/iPXE/arch), offer building for each mode, lease allocation/expiry. |
| TFTP | Option negotiation, path traversal rejection, windowed transfer with simulated loss. |
| Names | Every validation rule (§9.4.5). |
| Scripts | Golden-file tests for every iPXE template, sanitization tests. |
| VHDX | Header selection (corrupt one copy), region/metadata parsing, BAT math, every payload state, parent resolution + linkage mismatch, chain reads. |
| Overlay | Random write/read model test against an in-memory reference disk (proptest), RMW edges, journal replay after a simulated crash. |
| iSCSI | PDU round trips, login negotiation table, discovery filtering, READ/WRITE with R2T sequences, sense data format, CmdSN window. |

### 14.2 Fixture generation (`tools/dev/make-test-vhdx.ps1`)

Uses `New-VHD` (Hyper-V module) or `diskpart`, falling back to virtdisk through our own CLI subcommand `ictd-server dev make-fixtures`. It creates small (64–256 MB) dynamic, fixed and differencing VHDX files with known patterns written through an attached disk, then records raw SHA-256 hashes in `tests/fixtures/hashes.json`.

### 14.3 Integration tests

1. **Windows iSCSI Initiator test (no boot):** run the target with a test VHDX. On a second machine/VM, use `iscsicpl.exe` → Quick Connect → the disk appears → initialize, format NTFS, copy 2 GB, verify, disconnect, reconnect, verify.
2. **libiscsi test suite** (`iscsi-test-cu` in WSL/Linux): run the SCSI/iSCSI compliance subsets for `Read10/16`, `Write10/16`, `Inquiry`, `ReadCapacity`, `TestUnitReady`, `iSCSI.Login*`. Track pass/fail in `docs/protocol-notes/libiscsi-results.md`.
3. **Disk hash equivalence:** the engine vs virtdisk raw read (§9.6.2).

### 14.4 End-to-end lab

`tools/lab/New-IctdTestLab.ps1` creates:
- Hyper-V **Internal** switch `ICTD-Lab`, host vEthernet IP `192.168.100.1/24`.
- VM `ictd-uefi-01`: Generation 2, Secure Boot **off**, 4 GB RAM, network adapter on `ICTD-Lab`, boot order Network first, **no disk**.
- VM `ictd-bios-01`: Generation 1 with Legacy Network Adapter (for PXE in BIOS mode).

> [!NOTE]
> Hyper-V VMs prove the PXE/iPXE/registration/iSCSI path. Windows booting **over iSCSI inside a Hyper-V VM** depends on the synthetic NIC driver being usable at boot. Phase 0 checks this. If it does not work, use VirtualBox (Intel PRO/1000 NIC, which Windows supports inbox) or, best of all, **one real lab PC** connected to the server through a switch. The final acceptance always uses real lab hardware.

E2E scenarios (`tests/e2e/README.md`):

| ID | Scenario | Expected |
|----|----------|----------|
| E1 | Unknown UEFI PC boots | Prompt appears, `LAB1-PC01` saved, Windows boots, `hostname` = `LAB1-PC01`, console shows Online |
| E2 | Duplicate name | Error shown, re-prompt |
| E3 | Invalid name (`PC 01`, `1234`, 16+ chars) | Error, re-prompt |
| E4 | Second boot | No prompt, boots in < 60 s |
| E5 | Restore mode | Create a file on the desktop, reboot → file is gone |
| E6 | Persistent mode | File survives a reboot |
| E7 | Rename in console | Next boot has the new hostname |
| E8 | 10 clients boot at once | All reach the desktop, no errors |
| E9 | Pull the server network cable 5 s while a client runs | Client survives (iSCSI reconnect) |
| E10 | Restart the server service while a client is offline | Client boots normally afterwards |
| E11 | BIOS PC with UEFI image | Clear error message on screen |
| E12 | Edit session + commit | New version, clients get it on next boot, old version still served to running clients |

---

## 15. Phased Roadmap (Tasks and Acceptance Criteria)

Each task has an ID. The AI agent updates the **Status** table in MUSTREAD.md after each task. A phase is done only when **all** of its acceptance criteria pass.

### Phase 0 — Spikes and Lab Setup (de-risk before building)

| ID | Task |
|----|------|
| P0.1 | Install the toolchain: Rust stable MSVC, Visual Studio Build Tools (C++ workload), Git, WSL Ubuntu (for iPXE builds), Hyper-V. |
| P0.2 | Build iPXE with `tools/ipxe/build.sh`. Pin the commit in `IPXE_COMMIT`. |
| P0.3 | **Known-good reference boot:** in a Linux VM run `targetcli` (LIO iSCSI target) + `dnsmasq` (proxyDHCP+TFTP) + a static HTTP server. Install Windows to the iSCSI LUN using the `sanhook` method from a reference PC/VM. Confirm Windows boots diskless with iBFT. This proves the Windows side and the hardware/NIC before we write our own target. Record the findings. |
| P0.4 | Determine the test platform: does Windows iSCSI-boot work in a Hyper-V Gen2 VM? VirtualBox? A real lab PC (mandatory)? |
| P0.5 | **Spike: virtdisk + hive injection** (small Rust bin): create a differencing child of a Windows VHDX, attach, find the volume, `RegLoadAppKeyW`, write ComputerName, detach. Verify the parent hash is unchanged, the child `LogGuid = 0`, and that booting the child shows the new name. |
| P0.6 | **Spike: DHCP sockets on Windows:** broadcast receive/send on a multi-NIC host (see §9.1 warning). |
| P0.7 | Test Method B (Disk2vhd conversion) on one lab PC model. |

**Acceptance:** a Windows client boots diskless from the reference stack (P0.3). The injection spike works (P0.5). The socket approach is decided (P0.6). Findings are written to `docs/protocol-notes/phase0-findings.md`, and new ADRs are added if anything changed.

### Phase 1 — Project Skeleton

| ID | Task |
|----|------|
| P1.1 | Create the workspace + all crates (empty libs/bins compiling), `rust-toolchain.toml`, `.cargo/config.toml` (static CRT), `.gitignore`, `README.md`. |
| P1.2 | `ictd-common`: config load/save with defaults + validation, paths, `Mac` type (parse any format → canonical), `ClientName` validation, `Iqn` helpers, `ServerEvent` enum, logging init (console + rolling file). |
| P1.3 | `ictd-db`: open + migrate, repositories for clients/images/versions/leases/events, with unit tests on a temp DB. |
| P1.4 | `ictd-net`: list IPv4 interfaces (name, IP, mask, MAC, speed, DHCP-enabled flag). |
| P1.5 | `ictd-server`: `run` (console mode) starts the tokio runtime, loads config, opens the DB, prints interfaces, shuts down cleanly on Ctrl+C. `check` subcommand. |
| P1.6 | `ictd-api`: skeleton router with token auth + `/api/v1/status`. |
| P1.7 | CI script (`tools/dev/ci.ps1`): `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`. |

**Acceptance:** `cargo build --release` produces 3 exes. `ictd-server run` starts and stops cleanly, and `curl -H "Authorization: Bearer ..." http://127.0.0.1:9180/api/v1/status` returns JSON. CI script passes.

### Phase 2 — Network Boot Services (up to the name prompt)

| ID | Task |
|----|------|
| P2.1 | DHCP codec + classification (unit tests). |
| P2.2 | ProxyDHCP (67 + 4011). |
| P2.3 | Full DHCP mode + lease store. |
| P2.4 | TFTP server with options; serves `assets/ipxe` copied to `<data_dir>\tftp`. |
| P2.5 | HTTP boot API: `/boot.ipxe`, `/register.ipxe`, `/wait.ipxe` with templates + sanitization + name validation + rate limit. Provisioning is **stubbed** (marks ready immediately; the boot script points at a dummy target). |
| P2.6 | ClientManager: register client, runtime status, events. |
| P2.7 | Port-conflict detection and clear error reporting. |

**Acceptance:** the UEFI VM and the BIOS VM both PXE boot → iPXE → registration prompt. Typing `LAB1-PC01` saves it to the DB (visible via the API). Duplicate/invalid names re-prompt. The second boot skips the prompt and reaches the (stub) sanboot. Works in **both** proxy and full DHCP modes.

### Phase 3 — Storage Engine (read path + overlay)

| ID | Task |
|----|------|
| P3.1 | `BlockDevice` trait, `ZeroDevice`, `RawFileDevice`. |
| P3.2 | VHDX reader: headers, region table, metadata, BAT, payload states, sector bitmaps. |
| P3.3 | Parent locator + chain opening + linkage validation. |
| P3.4 | Fixture generator + hash-equivalence test vs virtdisk. |
| P3.5 | Overlay `.wb` + journal + bitmap + RMW + model-based proptest. |
| P3.6 | `ictd-server dev hash-disk <vhdx>` CLI for manual checks. |

**Acceptance:** all fixture hashes match virtdisk raw reads, including a real 60+ GB Windows VHDX and a 2-level chain. Overlay proptests pass 10,000 cases. Read throughput from a warm cache ≥ 1 GB/s locally (benchmark with `cargo bench` or a timed CLI).

### Phase 4 — iSCSI Target

| ID | Task |
|----|------|
| P4.1 | PDU codec + digests. |
| P4.2 | Login state machine + negotiation + discovery. |
| P4.3 | Full-feature: SCSI commands, Data-In, R2T/Data-Out, NOP, logout, task management. |
| P4.4 | SessionRegistry + IP check + session reinstatement + timeouts. |
| P4.5 | Windows initiator manual test (§14.3-1) with a raw/VHDX + overlay device. |
| P4.6 | libiscsi compliance subset. |
| P4.7 | **First diskless boot:** serve the P0.3-produced master (converted to VHDX, or created via Method B) with an overlay to the VM/lab PC through `sanboot`. |

**Acceptance:** the Windows initiator can format/copy/verify. The libiscsi subset passes (failures documented and justified). **A client boots Windows to the desktop from ICTDiskless** in restore mode, and the overlay discards changes on reboot.

### Phase 5 — Provisioning and Full Registration Flow (MVP core complete)

| ID | Task |
|----|------|
| P5.1 | `ictd-winapi`: virtdisk create/attach/detach, physical path, disk online/offline ioctls, volume enumeration, `RegLoadAppKeyW` hive wrapper, sparse files. Unit/integration tests (admin-only tests marked `#[ignore]`, run manually). |
| P5.2 | Provisioner queue + steps (§9.8) with a Drop guard for detach. |
| P5.3 | ImageManager import (MVP): validate + copy + firmware detection + checks (§9.10.1). |
| P5.4 | Wire `prepare_boot` (§9.5): close stale sessions, reset L2, provision when needed, register the target. |
| P5.5 | Rename → L1 outdated → re-provision on next boot. |
| P5.6 | Status state machine (§9.9) driven by DHCP/HTTP/iSCSI events. |

**Acceptance:** scenarios **E1–E5, E7, E10, E11** pass on real lab hardware. **This is the MVP functional milestone.**

### Phase 6 — Windows Service + Admin Console

| ID | Task |
|----|------|
| P6.1 | Service mode, install/uninstall, recovery options, graceful stop with warning. |
| P6.2 | Firewall rule management. |
| P6.3 | Complete the admin REST API (§9.11, MVP endpoints). |
| P6.4 | `ictd-console`: Dashboard, Clients, Images (import + activate), Network, Settings, Logs. |
| P6.5 | First-run wizard. |

**Acceptance:** after a server reboot with nobody logged in, clients still boot. Every MVP action is possible from the GUI. The GUI shows live status changes within 2 s.

### Phase 7 — Image Lifecycle (edit + install modes)

| ID | Task |
|----|------|
| P7.1 | VHDX writer (`create_differencing`, `create_dynamic`) + verification. |
| P7.2 | Image sessions (DB + API + GUI), session targets, install-mode script. |
| P7.3 | Commit/discard jobs with progress; activate; prepare all clients. |
| P7.4 | Retire version, chain-depth warning, consolidate. |
| P7.5 | Method A guide validated end-to-end. |

**Acceptance:** E12 passes. A fresh master is created entirely through Method A on a lab PC.

### Phase 8 — Agent and Remote Control

| ID | Task |
|----|------|
| P8.1 | `ictd-agent` service: config, heartbeat, commands, hostname check. |
| P8.2 | Server: agent endpoints, command queue, Online status. |
| P8.3 | Wake-on-LAN (magic packet to the subnet broadcast, UDP 9). |
| P8.4 | `ictd-prep.ps1` complete (all §10.4 steps, `-EnableIscsiBoot`, `-Finalize`, agent install). |
| P8.5 | GUI actions: wake/reboot/shutdown/message (single + bulk). |

**Acceptance:** the console can wake, message, reboot and shut down the whole lab. The logged-in user is visible.

### Phase 9 — Hardening and Performance

| ID | Task |
|----|------|
| P9.1 | iSCSI pipelining + TCP tuning. |
| P9.2 | Benchmarks (`diskspd` on the client, server throughput), 10/30-client boot storm tests. Add the app cache only if needed (ADR-007). |
| P9.3 | CHAP (target-side) + iPXE `username/password` in the boot script. |
| P9.4 | Persistent mode hardening (crash tests: kill the server mid-write, verify the journal). |
| P9.5 | Installer (Inno Setup) + Defender exclusion + power settings. |
| P9.6 | User guide (`docs/user-guide.md`) for the school IT admin, in plain language. |

**Acceptance:** the performance targets in §13.1 are met or documented. E6, E8 and E9 pass. The installer works on a clean Windows 11 Pro.

### Phase 10 — Pilot

Run one real lab for 2 weeks. Collect the event logs and issues, then fix them. Go/no-go for school-wide rollout.

### Roadmap overview

```mermaid
flowchart LR
    P0["P0 Spikes"] --> P1["P1 Skeleton"] --> P2["P2 PXE + Prompt"] --> P3["P3 Storage"] --> P4["P4 iSCSI"] --> P5["P5 Provision = MVP"]
    P5 --> P6["P6 Service + GUI"] --> P7["P7 Edit/Install"] --> P8["P8 Agent"] --> P9["P9 Hardening"] --> P10["P10 Pilot"]
```

---

## 16. Risks and Mitigations

| # | Risk | Impact | Mitigation |
|---|------|--------|------------|
| R1 | Windows iSCSI boot fails on the lab NIC (driver / Realtek quirks) | Blocks everything | Phase 0 test on **real lab hardware** with a known-good target first. Vendor drivers, power saving off. |
| R2 | VHDX parsing bug → corrupted reads | Clients BSOD | Hash-equivalence tests vs virtdisk. Never write L0/L1 at serve time. |
| R3 | Host auto-mounts a client disk | Corruption | ADR-004: host mounts L1 only during provisioning, single worker, no live session. |
| R4 | Secure Boot required by school policy | No iPXE boot | Disable Secure Boot (MVP). Future: signed shim chain. |
| R5 | Boot storm (whole class powers on at once) | Slow boots | 10 GbE, NVMe, RAM cache, pre-provisioning, staged Wake-on-LAN. |
| R6 | Existing school DHCP already sends PXE options | Wrong boot server | Topology docs, `dhcp.mode = off` option, `check` diagnostics. |
| R7 | Client IP changes while running (proxy mode) | Client BSOD | Long leases / reservations. Full DHCP mode with fixed IPs on an isolated lab. |
| R8 | Server stopped/crashed while clients run | All clients crash | Windows Service with auto-restart, GUI warning before stop, UPS recommendation. |
| R9 | Fast Startup left enabled in the master | Wrong hostname, inconsistent state | Import validation error, `ictd-prep.ps1`. |
| R10 | iPXE GPL obligations | Legal | §9.4.6 compliance steps. |
| R11 | Windows licensing / activation | Activation failures | KMS / volume licensing guidance in the user guide. |
| R12 | AI agent loses context across sessions | Inconsistent code | MUSTREAD.md rules + status tracking + ADR log. |

---

## 17. Open Decisions

These have defaults in this plan. Confirm or change them before Phase 1 and record the answer in MUSTREAD.md.

| # | Question | Default in plan |
|---|----------|-----------------|
| D1 | Implementation language | Rust |
| D2 | Lab PCs firmware: UEFI or Legacy BIOS? (one image per firmware type) | UEFI, Secure Boot off |
| D3 | Network: isolated lab switch (full DHCP) or shared school network (proxyDHCP)? | Support both; recommend isolated |
| D4 | Windows edition for the master | Windows 11 Education / IoT LTSC |
| D5 | Workgroup or Active Directory domain? | Workgroup (MVP) |
| D6 | Number of lab PCs + server hardware available | Plan for 40 PCs |
| D7 | Naming convention for PCs | Free text, validated (e.g. `LAB1-PC01`) |
| D8 | Are all lab PCs the same model/NIC? | Assumed yes |

---

## 18. References

- RFC 7143 — iSCSI Protocol (Consolidated): https://www.rfc-editor.org/rfc/rfc7143
- RFC 2131 / 2132 — DHCP and DHCP Options; RFC 4578 — DHCP PXE options (arch types)
- PXE Specification v2.1 (Intel)
- RFC 1350 / 2347 / 2348 / 2349 / 7440 — TFTP and options
- MS-VHDX — Virtual Hard Disk v2 Format: https://learn.microsoft.com/openspecs/windows_protocols/ms-vhdx/
- iPXE docs: https://ipxe.org/docs, commands: https://ipxe.org/cmd, settings: https://ipxe.org/cfg, Windows iSCSI install: https://ipxe.org/howto/msiscsi, `sanboot`: https://ipxe.org/cmd/sanboot
- iBFT specification (Microsoft): iSCSI Boot Firmware Table
- Win32 Virtual Disk API: https://learn.microsoft.com/windows/win32/api/virtdisk/
- `RegLoadAppKeyW`: https://learn.microsoft.com/windows/win32/api/winreg/nf-winreg-regloadappkeyw
- SCSI: T10 SPC-4, SBC-3 (command and sense definitions)
- QEMU `block/vhdx.c` (reference VHDX implementation)
- libiscsi test suite: https://github.com/sahlberg/libiscsi
- windows-rs: https://github.com/microsoft/windows-rs
