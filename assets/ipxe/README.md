# iPXE Boot Binaries

Place the compiled iPXE binaries here before running `ictd-server.exe` in the lab:
- `undionly.kpxe` (Legacy BIOS PXE)
- `snponly.efi` (UEFI x64 default)
- `ipxe.efi` (UEFI x64 fallback)
- `SOURCE.txt` (generated automatically by `tools/ipxe/build.sh` for GPLv2 compliance)

To build them from WSL Ubuntu:

```bash
sudo apt-get update && sudo apt-get install -y build-essential git perl liblzma-dev mtools
bash tools/ipxe/build.sh
```
