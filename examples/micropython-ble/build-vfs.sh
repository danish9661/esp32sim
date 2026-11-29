#!/bin/sh
# Build a LittleFS image containing this directory's main.py for the auto-created vfs
# partition of the official ESP32_GENERIC{,_C3,_C6} v1.29.0 image. The combined firmware
# has nvs at 0x9000, phy_init 0xf000 and factory 0x10000..0x200000; MicroPython creates
# its vfs in the remaining 2 MiB from 0x200000 (no "vfs" partition in the ptable).
# Geometry: littlefs v2, 4096-byte blocks, 32-byte pages, 2 MiB (MicroPython's ESP32 vfs).
#   examples/micropython-ble/build-vfs.sh [SOURCE.py] [OUT.bin]
set -e
SRC=${1:-$(dirname "$0")/main.py}
OUT=${2:-$(dirname "$0")/../../web/wasm/fw/public/mpy-ble-vfs.bin}
case $SRC in /*) ;; *) SRC=$(pwd)/$SRC ;; esac
case $OUT in /*) ;; *) OUT=$(pwd)/$OUT ;; esac
cd "$(dirname "$0")"
MKLITTLEFS=${MKLITTLEFS:-$(command -v mklittlefs || echo "$HOME/.arduino15/packages/esp32/tools/mklittlefs/4.0.2-db0513a/mklittlefs")}
[ -x "$MKLITTLEFS" ] || { echo "mklittlefs not found: set MKLITTLEFS" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/fs"
cp "$SRC" "$tmp/fs/main.py"
touch -t 202601010000 "$tmp/fs" "$tmp/fs/main.py"
"$MKLITTLEFS" -c "$tmp/fs" -b 4096 -p 32 -s 2097152 "$OUT" >/dev/null
# Do not trim: littlefs stores block_count=512 in its superblock and refuses to mount
# a shortened image (mklittlefs -l reports "Invalid block count"). Unused blocks are
# 0xff, which is also the emulator's erased flash, so the full image costs no emulation.
"$MKLITTLEFS" -l "$OUT"
sha256sum "$OUT"
