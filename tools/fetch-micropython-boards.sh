#!/bin/sh
# The official BLE-capable MicroPython image the esp32sim proofs boot (MIT; the image
# also links ESP-IDF and Espressif's BLE/PHY libraries). Downloads the combined
# firmware and the pinned .meta.zip (ELF + map) for ESP32_GENERIC_C3 v1.29.0 into
# web/wasm/fw/; the ELF supplies the VHCI symbols esp32sim_ble_virtual hooks.
# Firmware and ELF are git-ignored; manifests/scripts pin their SHA-256.
#   tools/fetch-micropython-boards.sh [DIR]     default web/wasm/fw
set -e
cd "$(dirname "$0")/.."
DIR=${1:-web/wasm/fw}
URL=https://micropython.org/resources/firmware
sha256_ok() {
  if command -v shasum >/dev/null 2>&1; then echo "$2  $1" | shasum -a 256 -c >/dev/null 2>&1
  else echo "$2  $1" | sha256sum -c >/dev/null 2>&1; fi
}
mkdir -p "$DIR"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# NAME:BIN:META:ELF — the three generic ESP32 boards whose v1.29.0 images
# expose the NimBLE `bluetooth` module and whose ELFs supply the VHCI symbols.
for spec in \
  'ESP32_GENERIC_C3-20260824-v1.29.0:bf72ed9eb88ad3a8f49d02c3d371f9ea34c90a8a303aeb9e324d8efd4a2a655a:3bbdb71028781772efe910baccebf6807ca445145be28685153f71ef3b0ca177:9667dce7d32e5c9ff97c553eba63db8587d1797365841acb49e72a7c14f765d5' \
  'ESP32_GENERIC_S3-20260824-v1.29.0:1dd9dcd27ba2d6a1cb7f7b49a063f46d3d807d68b0151161233920228285e300:71a47ff344ceff74d2f8c7bff4c91c56ca58a85b296478a8a0c745ffc8e40394:2b4e7ca7685957fba8ac3ba88473c85a69ad20886b961489494efbf8a17074ba' \
  'ESP32_GENERIC_C6-20260824-v1.29.0:3688ba4e2c3949e639f5772e99fdb0efa1258b162a496133f78c108434195c89:af2f1a0fd714433d54e11c5d599f11d15c87d2cdd3b040ef263f5a6747dba8ca:9bc6f6eb17ae2251173b8378f1cef9e204d57efdc89666a232788f4ece69e185'; do
  NAME=${spec%%:*}; rest=${spec#*:}
  SHA_BIN=${rest%%:*}; rest=${rest#*:}
  SHA_META=${rest%%:*}; SHA_ELF=${rest#*:}
  if [ -f "$DIR/$NAME.bin" ] && sha256_ok "$DIR/$NAME.bin" "$SHA_BIN"; then
    echo "$NAME image already in $DIR"
  else
    curl -fsSL --retry 5 --retry-all-errors --retry-delay 5 "$URL/$NAME.bin" -o "$tmp/$NAME.bin"
    sha256_ok "$tmp/$NAME.bin" "$SHA_BIN" || { echo "$NAME.bin: SHA-256 mismatch" >&2; exit 1; }
    mv "$tmp/$NAME.bin" "$DIR/$NAME.bin"
    echo "$NAME image fetched into $DIR"
  fi
  if [ -f "$DIR/$NAME.elf" ] && sha256_ok "$DIR/$NAME.elf" "$SHA_ELF"; then
    echo "$NAME ELF already in $DIR"
  else
    curl -fsSL --retry 5 --retry-all-errors --retry-delay 5 "$URL/$NAME.meta.zip" -o "$tmp/meta.zip"
    sha256_ok "$tmp/meta.zip" "$SHA_META" || { echo "$NAME.meta.zip: SHA-256 mismatch" >&2; exit 1; }
    rm -rf "$tmp/x"; unzip -o "$tmp/meta.zip" -d "$tmp/x" >/dev/null
    cp "$tmp/x/$NAME.elf" "$DIR/$NAME.elf"
    sha256_ok "$DIR/$NAME.elf" "$SHA_ELF" || { echo "$NAME.elf: SHA-256 mismatch" >&2; exit 1; }
    echo "$NAME ELF extracted into $DIR"
  fi
done
