# ⚠️ MUSTREAD — ICTDiskless (read this FIRST, every session)

> This file is the **memory** of the project. An AI agent (or a human) starting work must read it
> fully before touching code, and must **update the Status and Session Log** before finishing.
> The full blueprint is in [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md). Section numbers below (§) refer to that file.

---

## 1. What we are building (30-second summary)

**ICTDiskless** is a CCBoot-like **diskless boot server for school computer labs**, written as native Windows executables.

- The server PC stores one **read-only master Windows image (`.vhdx`)**.
- Lab PCs boot over the network: **PXE → iPXE → HTTP script → iSCSI `sanboot`**. Windows then runs from the server's disk over iSCSI, using iBFT.
- **First boot of an unknown PC:** an iPXE text prompt asks **"Enter PC name"**. The name is validated, saved (bound to the MAC), and **injected into the client's registry offline** before Windows boots. Windows starts with that hostname.
- Each client has its own small **client layer (L1)** holding its hostname, and a **writeback overlay (L2)** that collects its writes. L2 is wiped on reboot in **restore mode**.
- An admin GUI shows every client (name, MAC, IP, status, image) and lets the admin manage them.

Binaries: `ictd-server.exe` (Windows Service, all network services), `ictd-console.exe` (egui admin GUI over the localhost REST API), `ictd-agent.exe` (optional, runs inside the client Windows).

---

## 2. Read order for a new session

1. [AGENTS.md](AGENTS.md) (always-on root rule) and this file, completely.
2. [docs/technical/00-architecture-and-workspace.md](docs/technical/00-architecture-and-workspace.md) through [05-struggles-fixes-and-unfixed-issues.md](docs/technical/05-struggles-fixes-and-unfixed-issues.md) for current code-accurate internals and open bugs.
3. **§15 Phased Roadmap** in IMPLEMENTATION_PLAN.md: find the current phase and task (see Status below).
4. The component section of IMPLEMENTATION_PLAN.md for the task you are about to do (§9.x).
5. `docs/protocol-notes/` and `docs/adr/` (once they exist) for findings from earlier sessions.
6. Then look at the code.

---

## 3. Non-negotiable rules (invariants)

Break any of these and clients get corrupted disks or the project loses coherence.

1. **L0 (image versions) is NEVER written while serving.** Image files are opened read-only and shared. Changes happen only by creating a *new* version file (ADR-006).
2. **The host Windows never mounts a VHDX that a client is currently using.** L1 is attached on the host **only** inside the provisioner, **only** when the client has no live iSCSI session, and always detached afterwards (Drop guard) (ADR-004).
3. **Never reset/delete a writeback (L2) while any iSCSI session of that client is alive.** Resets happen only in `prepare_boot`, triggered by a fresh `/boot.ipxe` request, after stale sessions are force-closed (§9.5, §9.6.4).
4. **The hostname is set by offline registry injection into L1** (`RegLoadAppKeyW` → `ControlSet00n` from `Select\Current`). Do not invent another mechanism without a new ADR (ADR-005).
5. **Every value placed into an iPXE script is sanitized.** Client names are validated by `ClientName` (§9.4.5): 1–15 chars, `A-Z a-z 0-9 -`, no leading/trailing hyphen, not all digits, not reserved, unique case-insensitive, stored UPPERCASE.
6. **The admin API binds to `127.0.0.1` only** and requires the Bearer token. Never expose it to the LAN.
7. **ProxyDHCP mode never assigns IPs and never answers non-PXE packets.** It must not disturb the school's DHCP server.
8. **Provisioning is serialized** (single worker queue). There is never more than one virtdisk attach at a time.
9. **Never hold a lock across `.await`.** Disk IO runs on the blocking pool, not on async tasks.
10. **No `unwrap()`/`expect()` in non-test code** except for proven invariants with a comment. Use `thiserror` in libs and `anyhow` in bins.
11. **All `unsafe` Win32 calls live in `ictd-winapi`** behind safe wrappers with RAII handle types.
12. **Don't change an ADR silently.** Add a new ADR (in §5.2 of the plan + `docs/adr/`) and update the Decision Log below.
13. **Do not skip phase acceptance criteria.** A phase is done only when all its acceptance checks pass and are recorded.
14. **Do not build or install anything outside the workspace** without telling the user (Hyper-V, WSL, drivers, firewall changes on the dev machine).

---

## 4. Architecture in one picture

```mermaid
flowchart LR
    PC["Lab PC firmware PXE"] -->|"DHCP :67/:4011"| DHCP
    PC -->|"TFTP :69 (iPXE binary only)"| TFTP
    IPXE["iPXE on PC"] -->|"HTTP :8080 boot.ipxe / register.ipxe / wait.ipxe"| BOOT
    IPXE -->|"iSCSI :3260 sanboot"| ISCSI
    WIN["Windows on PC (iBFT)"] -->|"iSCSI re-login"| ISCSI
    subgraph Server["ictd-server.exe"]
        DHCP["DHCP / ProxyDHCP"]
        TFTP["TFTP"]
        BOOT["HTTP Boot API"] --> CM["ClientManager + SQLite"]
        CM --> PROV["Provisioner: L1 create + hostname inject"]
        ISCSI["iSCSI Target"] --> L2["L2 Overlay .wb (per client, RW)"]
        L2 --> L1["L1 Client layer VHDX (hostname)"]
        L1 --> L0["L0 Image chain vNNN.vhdx (shared, RO)"]
        API["Admin API 127.0.0.1:9180"] --> CM
    end
    GUI["ictd-console.exe"] --> API
```

---

## 5. Key facts cheat sheet

| Item | Value |
|------|-------|
| Language / toolchain | Rust stable, `x86_64-pc-windows-msvc`, static CRT |
| Workspace crates | `ictd-common, ictd-db, ictd-net, ictd-dhcp, ictd-tftp, ictd-boot, ictd-storage, ictd-iscsi, ictd-winapi, ictd-provision, ictd-core, ictd-api, ictd-server(bin), ictd-console(bin), ictd-agent(bin)` |
| Crate dependency direction | `common` ← `db, net, storage, winapi` ← `dhcp, tftp, iscsi, provision` ← `core` ← `boot, api` ← `server`. `console` → `api` + `common`. `agent` → `common`. **No cycles.** |
| Ports | DHCP UDP 67, ProxyDHCP UDP 4011, TFTP UDP 69, HTTP boot TCP 8080, iSCSI TCP 3260, Admin API TCP 127.0.0.1:9180 |
| Config file | `C:\ProgramData\ICTDiskless\config.toml` (+ `admin.token`) |
| Data dir (default) | `D:\ICTDiskless\` → `images\`, `clients\`, `tftp\`, `db\ictd.sqlite3`, `logs\`, `tmp\` |
| iPXE files | BIOS `undionly.kpxe`, UEFI `ipxe.efi` (ProxyDHCP default; Full DHCP uses `snponly.efi` fallback candidate), built from pinned commit in `tools/ipxe/IPXE_COMMIT` |
| iPXE detection | DHCP option 77 = `iPXE` or option 175 present → reply with `http://<server>:8080/boot.ipxe` |
| Arch (option 93) | `0` BIOS, `7`/`9` UEFI x64 |
| MAC canonical form | lowercase hyphen `52-54-00-12-34-56` |
| Target IQN | `iqn.2026-11.id.ictdiskless:client.0007` (sessions: `...:session.<id>`) |
| Initiator IQN | `iqn.2026-11.id.ictdiskless:initiator.<macraw>` |
| Logical / physical block size | 512 / 4096 (4Kn images unsupported in MVP) |
| Writeback cluster | 4096 bytes, sparse `.wb` + `.wbj` journal |
| Hostname registry values | `ControlSet00n\Control\ComputerName\ComputerName\ComputerName`, `ControlSet00n\Services\Tcpip\Parameters\Hostname` and `NV Hostname` |
| Client modes | `restore` (default), `persistent`; image sessions: `install`, `edit` |
| Client statuses | `Offline, Pxe, Registering, Provisioning, BootingFirmware, BootingWindows, Online, Error` |
| Specs | iSCSI RFC 7143, DHCP RFC 2131/2132/4578, TFTP RFC 1350/2347/2348/2349/7440, MS-VHDX, SPC-4/SBC-3 |

---

## 6. Coding conventions

- `cargo fmt` + `cargo clippy --all-targets -- -D warnings` must be clean before you finish a task. Use `tools/dev/ci.ps1` once it exists.
- Libraries: `thiserror` error enums per crate. Binaries: `anyhow`.
- Logging: `tracing` macros with structured fields, e.g. `info!(mac = %mac, name = %name, "client registered")`. Never `println!` in server code.
- Protocol codecs (DHCP, TFTP, iSCSI PDU, VHDX structs) are **pure functions over byte slices**. They get round-trip tests (`proptest`) and no IO.
- Every module starts with a short `//!` doc comment that names the spec section it implements (e.g. `//! RFC 7143 §11.2 SCSI Command PDU`).
- Tests that need Administrator rights or real hardware are marked `#[ignore = "requires admin"]` and documented in `tests/e2e/README.md`.
- Use little-endian for VHDX and big-endian for iSCSI/SCSI/DHCP network fields. Be explicit (`u32::from_be_bytes`).
- Use `std::os::windows::fs::FileExt::seek_read/seek_write` for positional IO. Open shared image files once per process.
- Never hard-code paths, ports or IQN prefixes. They come from config.
- Keep functions small. Prefer a new module over a 1000-line file.

---

## 7. Build and test commands

```powershell
# Build everything
cargo build --release
# Run the server in console mode (needs an elevated terminal for ports < 1024 and virtdisk)
.\target\release\ictd-server.exe run
# Tests (unit)
cargo test --workspace
# Admin/hardware tests (manual, elevated)
cargo test --workspace -- --ignored
# Lint
cargo fmt --all -- --check; cargo clippy --workspace --all-targets -- -D warnings
# iPXE (inside WSL Ubuntu)
bash tools/ipxe/build.sh
# Hyper-V test lab (elevated)
.\tools\lab\New-IctdTestLab.ps1
```

---

## 8. Session workflow for AI agents

**At session start**
- [ ] Read this file and the relevant plan sections.
- [ ] Check **Status** → pick the first task that is not done in the current phase.
- [ ] Re-read the acceptance criteria of that phase.
- [ ] Check `git status` / `git log -5` to see what the last session did.

**While working**
- [ ] Implement one task ID at a time. Keep commits scoped: `P3.2: VHDX BAT parsing`.
- [ ] Write the tests together with the code.
- [ ] If you find that the plan is wrong or incomplete, **stop and record it** (Session Log + Open Questions). Ask the user when it changes behavior. Do not silently diverge.

**At session end (mandatory)**
- [ ] `cargo fmt`, `clippy`, `test` pass.
- [ ] Update the **Status** table (task states + "Next task").
- [ ] Append an entry to the **Session Log** (what was done, what is broken, what's next).
- [ ] Record new decisions in the **Decision Log** and new findings in `docs/protocol-notes/`.

---

## 9. Current Status

> **Current phase:** Phase 9 (Hardening & Pilot) / Hardware Bring-Up
> **Next task:** Validate live PXE/iSCSI boot on a real `172.30.x.x` lab PC (`P0.3` / `P0.4` / `P0.7` / `E1`–`E12`) and run `diskspd` / 25-PC boot storm benchmarks (`P9.2`).

| Phase | Name | State | Notes |
|-------|------|-------|-------|
| P0 | Spikes and lab setup | 🟨 In progress | P0.1, P0.2 (`assets/ipxe/` built via WSL 1 Ubuntu), P0.5 (`virtdisk` + hash equivalence), P0.6, and VirtualBox UEFI/VirtIO Win10 LTSC PXE/iSCSI end-to-end boot (restore, edit session commit, standalone VHDX merge) done; live physical `172.30.x.x` lab PC boot & Legacy BIOS pending |
| P1 | Project skeleton | ✅ Done | Workspace, `ictd-common`, `ictd-db`, `ictd-winapi`, `ictd-net`, `ictd-api`, `ictd-server` CLI, `ci.ps1` |
| P2 | Network boot services (up to name prompt) | ✅ Done | DHCP (Proxy + Full), TFTP, HTTP boot & name registration, `ClientManager` |
| P3 | Storage engine | ✅ Done | `BlockDevice`, MS-VHDX v1 reader + chain validation, `.wb` sparse overlay + `.wbj`/`.wbm` journal, `proptest` + virtdisk hash equivalence |
| P4 | iSCSI target | ✅ Done | RFC 7143 iSCSI target + SPC-4/SBC-3 SCSI + MD5 CHAP + loopback tests |
| P5 | Provisioning + full flow (**MVP**) | ✅ Done | `ictd-winapi` virtdisk/ioctl/volume/`RegLoadAppKeyW` + `ictd-provision` serialized queue + L0/L1/L2 boot wiring |
| P6 | Windows service + admin console | ✅ Done | `ictd-server` Windows Service + firewall CLI, full Admin REST API, `ictd-console.exe` native `egui` GUI + wizard |
| P7 | Image lifecycle (edit/install) | ✅ Done | Offline VHDX v1 writer (`create_dynamic`, `create_differencing`), edit/install session targets, commit/discard/retire |
| P8 | Agent + remote control | ✅ Done | `ictd-agent.exe` Windows Service + heartbeat/commands, Wake-on-LAN, `ictd-prep.ps1`, `New-IctdTestLab.ps1`, `ictd.iss`, `docs/user-guide.md` |
| P9 | Hardening + performance | 🟨 In progress | Inno Setup installer & user guide created; CHAP target option ready; benchmarks & 25-PC boot storm testing pending lab hardware |
| P10 | Pilot | ⬜ Not started | |

Legend: ⬜ Not started · 🟨 In progress · ✅ Done (all acceptance criteria passed) · ⛔ Blocked

**Task checklist for remaining bring-up:**

- [x] P0.1 Toolchain installed (`rustc 1.100.0`, VS 2022 Build Tools, Git)
- [x] P0.2 Built custom iPXE binaries (`undionly.kpxe`, `snponly.efi`, `ipxe.efi` + `SOURCE.txt` from commit `21f9cda4d5fdaa3ccb211bdc1e19ecad391fd6af`) in WSL 1 Ubuntu and verified live TFTP delivery on `172.30.1.18:69`
- [ ] P0.3 / P0.4 / P0.7 Boot & validate real `172.30.x.x` lab PC (`ictd-prep.ps1`)
- [x] P0.5 `virtdisk` create/attach/detach + hash-equivalence verified
- [x] P0.6 DHCP socket strategy on Windows verified (binds `bind_ip:67` alongside `SharedAccess`)
- [ ] P9.2 Run 25-PC boot storm & `diskspd` benchmarks on lab hardware

---

## 10. Decision Log (summary of ADRs; full table in plan §5.2)

| ID | Decision |
|----|----------|
| ADR-001 | Rust, single Cargo workspace, static CRT |
| ADR-002 | PXE → TFTP (iPXE only) → HTTP script → iSCSI sanboot |
| ADR-003 | Own iSCSI target inside the app (no Windows Server role) |
| ADR-004 | Disk stack L0 (VHDX chain, own reader) + L1 (virtdisk differencing, hostname) + L2 (own `.wb` overlay). Host never mounts in-use disks |
| ADR-005 | Hostname via offline registry injection into L1 (`RegLoadAppKeyW`) |
| ADR-006 | Master is immutable; edits create new versions |
| ADR-007 | Rely on the OS file cache first; app cache only if benchmarks demand |
| ADR-008 | SQLite (rusqlite bundled) + TOML config |
| ADR-009 | Server is a Windows Service; GUI is a separate process using the localhost REST API + token |
| ADR-010 | GUI uses egui/eframe |
| ADR-011 | iPXE from pinned source with embedded script; `undionly.kpxe` / `snponly.efi` / `ipxe.efi` |
| ADR-012 | MVP iSCSI: no CHAP, per-target allowed-IP check; CHAP later |
| ADR-013 | Clients run with Secure Boot disabled (MVP) |
| ADR-014 | Name prompt in iPXE (`read`), validated server-side with re-prompt |

**User-confirmed decisions** (fill in as the user answers §17 Open Decisions):

| # | Question | Answer | Date |
|---|----------|--------|------|
| D1 | Language | **Rust** (stable MSVC, static CRT) | 2026-11-27 |
| D2 | Firmware (UEFI/BIOS) | _pending (default UEFI, Secure Boot off)_ | |
| D3 | Network topology / DHCP mode | **Shared lab network (`172.30.x.x` private IPs already assigned)** -> default `dhcp.mode = "proxy"` (ProxyDHCP); Full DHCP also supported | 2026-11-27 |
| D4 | Windows edition | _pending_ | |
| D5 | Workgroup / Domain | _pending (default workgroup)_ | |
| D6 | Lab size + server hardware | **~25 Gigabit PCs on 1 Gbps switch** | 2026-11-27 |
| D7 | Naming convention | _pending (free text prompt, e.g. `LAB1-PC01`)_ | |
| D8 | Lab PCs identical model/NIC? | _pending_ | |

---

## 11. Known pitfalls (read before debugging)

- **Fast Startup / hibernation in the master** → the hostname injection is bypassed. The master must have `powercfg /h off` and `HiberbootEnabled = 0`.
- **NIC power saving** in the client Windows → the NIC sleeps → disk lost → BSOD. Disable it in the master.
- **Port 67 busy** → the Windows "Internet Connection Sharing" (`SharedAccess`) service or the DHCP Server role is running on the server.
- **Spanning tree** on the switch → PXE times out. Enable PortFast/edge on client ports.
- **Secure Boot on** → iPXE won't load on UEFI clients.
- **Image firmware mismatch** → a GPT/UEFI image cannot boot a Legacy BIOS client, and vice versa.
- **Proxy mode + short DHCP leases** → a client IP change while Windows runs kills the iSCSI disk.
- **iPXE stale session at Windows handover** is normal. A new login for the same target closes the old session (session reinstatement).
- **Editing a parent VHDX breaks all children** (the DataWriteGuid linkage check fails). Never modify `vNNN.vhdx` after it is sealed.
- **Offline hives have no `CurrentControlSet`.** Resolve it via `Select\Current`.
- **Antivirus scanning `data_dir`** → slow boots. Add an exclusion.

---

## 12. Open questions / blockers

| # | Question | Raised | Status |
|---|----------|--------|--------|
| Q1 | Confirm Open Decisions D1–D8 with the user | 2026-11-27 | Open |

---

## 13. Session Log (append newest at the bottom)

| Date | Agent/Person | Summary | Next |
|------|--------------|---------|------|
| 2026-11-27 | Planning agent | Created MUSTREAD.md and IMPLEMENTATION_PLAN.md (architecture, specs, roadmap). No code written yet. | User confirms D1–D8, then start P0.1 |
| 2026-11-27 | Execution agent | Installed Rust/MSVC/Git (P0.1), verified ProxyDHCP socket binding on `172.30.1.18:67,4011` alongside `SharedAccess` (P0.6), implemented Phase 1 workspace skeleton + Phase 2 network boot services (DHCP Proxy/Full, TFTP, HTTP Boot API + name prompt, Core ClientManager, Admin API, `ictd-server.exe` CLI) and verified CI + release build + live smoke test. | Review checkpoint, then start Phase 3 (Storage Engine) & P0.2 iPXE build |
| 2026-11-27 | Execution agent + 5 subagents | Staged WSL features via DISM (`3010` pending reboot), implemented Phases 3–8 (`ictd-storage` VHDX reader/writer + `.wb` overlay, `ictd-iscsi` RFC 7143 target + SCSI + CHAP, `ictd-winapi` + `ictd-provision` virtdisk/hive L1 provisioning, `ictd-core` + `ictd-boot` + `ictd-api` + `ictd-server` Windows Service, `ictd-console` egui GUI, `ictd-agent`, `ictd-prep.ps1`, `ictd.iss`, `docs/user-guide.md`), corrected MS-VHDX Parent Locator GUID (`A8D35F2D-...`), and passed full CI + elevated `virtdisk` hash-equivalence tests + release build + live smoke test. | Reboot Windows to finish WSL activation, build iPXE (`tools/ipxe/build.sh`), and run real `172.30.x.x` lab pilot |
| 2026-11-27 | Execution agent | Installed WSL 1 Ubuntu (`Ubuntu` Version 1, `gcc 15.2.0`), pinned iPXE commit `21f9cda4d5fdaa3ccb211bdc1e19ecad391fd6af`, built `undionly.kpxe` (85,805 B), `snponly.efi` (308,224 B, `MZ`), `ipxe.efi` (1,171,456 B, `MZ`) + `assets/ipxe/SOURCE.txt` (P0.2), and verified bit-for-bit UDP TFTP RRQ (`blksize=1468`) delivery via `ictd-server.exe` on `172.30.1.18:69`. | Boot and validate a real `172.30.x.x` lab PC (`P0.3`/`P0.4`/`P0.7`) and run `P9.2` 25-PC benchmarks |
| 2026-12-02 | Execution agent | Fixed live image-switching `os error 32` (`SessionRegistry::unregister_client_targets`), switched ProxyDHCP UEFI bootfile to `ipxe.efi` + added `set keep-san 1` in `boot.ipxe`, proved 100% diskless Win10 LTSC 21H2 + WHQL `netkvm` + `ictd-agent` UEFI boot on VM `testpxe`, installed/committed `ICTExam 1.0.9` via Edit Session (`v002.vhdx`), merged `v001+v002` into verified standalone `.vhdx` (identical SHA-256 + diskless boot test), and authored `AGENTS.md` + `docs/technical/00..05`. | Resolve unfixed items (`full.rs` `snponly.efi`, noisy SCSI `INFO` logs, `ictd-prep.ps1` gaps), run `P0.3`/`P0.4`/`P0.7` real lab hardware, Legacy BIOS test, and `P9.2` benchmarks |
