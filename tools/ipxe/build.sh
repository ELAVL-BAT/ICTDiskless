#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
COMMIT=$(grep -v '^\s*#' "$SCRIPT_DIR/IPXE_COMMIT" | head -n1 | tr -d '[:space:]')
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/ipxe"
cd "$WORK/ipxe"
if git init && git remote add origin https://github.com/ipxe/ipxe.git && git fetch --depth 1 origin "$COMMIT"; then
    git checkout FETCH_HEAD
else
    cd "$WORK"
    rm -rf "$WORK/ipxe"
    git clone https://github.com/ipxe/ipxe.git "$WORK/ipxe"
    cd "$WORK/ipxe"
    git checkout "$COMMIT"
fi

cp "$SCRIPT_DIR"/config/local/*.h src/config/local/
cd src
make -j"$(nproc)" bin/undionly.kpxe          EMBED="$SCRIPT_DIR/embed.ipxe"
make -j"$(nproc)" bin-x86_64-efi/snponly.efi EMBED="$SCRIPT_DIR/embed.ipxe"
make -j"$(nproc)" bin-x86_64-efi/ipxe.efi    EMBED="$SCRIPT_DIR/embed.ipxe"

OUT="$SCRIPT_DIR/../../assets/ipxe"
mkdir -p "$OUT"
cp bin/undionly.kpxe bin-x86_64-efi/snponly.efi bin-x86_64-efi/ipxe.efi "$OUT/"
echo "iPXE commit $COMMIT, built $(date -u +%FT%TZ)" > "$OUT/SOURCE.txt"
