# ICTDiskless

Native Windows PXE + iPXE + iSCSI diskless boot server for school computer labs.

## Documentation

- [AGENTS.md](AGENTS.md) — Always-on workspace guide, invariants, commands, and documentation index for coding agents.
- [docs/technical/](docs/technical/00-architecture-and-workspace.md) — Full crate-by-crate technical code reference, wire formats, REST API, and engineering postmortem (issues fixed & unfixed).
- [docs/user-guide.md](docs/user-guide.md) — Lab administrator setup and operations guide.
- [MUSTREAD.md](MUSTREAD.md) — Project invariants, architecture cheat sheet, status tracker, and session workflow.
- [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) — Original blueprint, protocol specs, and phased roadmap.

## Build and Test

```powershell
# Format, clippy, and run workspace unit tests
.\tools\dev\ci.ps1

# Build release binaries (ictd-server.exe, ictd-console.exe, ictd-agent.exe)
cargo build --release

# Run diagnostics
.\target\release\ictd-server.exe check

# Run in console mode (elevated PowerShell recommended for UDP 67/69)
.\target\release\ictd-server.exe run
```
