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
NAME=ESP32_GENERIC_C3-20260824-v1.29.0
URL=https://micropython.org/resources/firmware
SHA_BIN=bf72ed9eb88ad3a8f49d02c3d371f9ea34c90a8a303aeb9e324d8efd4a2a655a
SHA_META=3bbdb71028781772efe910baccebf6807ca445145be28685153f71ef3b0ca177
SHA_ELF=9667dce7d32e5c9ff97c553eba63db8587d1797365841acb49e72a7c14f765d5
sha256_ok() {
  if command -v shasum >/dev/null 2>&1; then echo "$2  $1" | shasum -a 256 -c >/dev/null 2>&1
  else echo "$2  $1" | sha256sum -c >/dev/null 2>&1; fi
}
mkdir -p "$DIR"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
if [ -f "$DIR/$NAME.bin" ] && sha256_ok "$DIR/$NAME.bin" "$SHA_BIN"; then
  echo "MicroPython image already in $DIR"
else
  curl -fsSL --retry 5 --retry-all-errors --retry-delay 5 "$URL/$NAME.bin" -o "$tmp/$NAME.bin"
  sha256_ok "$tmp/$NAME.bin" "$SHA_BIN" || { echo "$NAME.bin: SHA-256 mismatch" >&2; exit 1; }
  mv "$tmp/$NAME.bin" "$DIR/$NAME.bin"
  echo "MicroPython image fetched into $DIR"
fi
if [ -f "$DIR/$NAME.elf" ] && sha256_ok "$DIR/$NAME.elf" "$SHA_ELF"; then
  echo "MicroPython ELF already in $DIR"
else
  curl -fsSL --retry 5 --retry-all-errors --retry-delay 5 "$URL/$NAME.meta.zip" -o "$tmp/meta.zip"
  sha256_ok "$tmp/meta.zip" "$SHA_META" || { echo "$NAME.meta.zip: SHA-256 mismatch" >&2; exit 1; }
  unzip -o "$tmp/meta.zip" -d "$tmp/x" >/dev/null
  cp "$tmp/x/$NAME.elf" "$DIR/$NAME.elf"
  sha256_ok "$DIR/$NAME.elf" "$SHA_ELF" || { echo "$NAME.elf: SHA-256 mismatch" >&2; exit 1; }
  echo "MicroPython ELF extracted into $DIR"
fi
