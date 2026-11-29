# MicroPython BLE on esp32sim

This directory holds the guest scripts and the LittleFS builder used by
`wasm/openhw-probe/micropython-ble-proof.mjs` and
`micropython-ble-hci-proof.mjs`:

- `main.py` — boot/activate smoke test (also used by `web/wasm/fw/mpy-c3-ble.json`).
- `scan.py` — observer: prints every `_IRQ_SCAN_RESULT`; host truth is the
  nearby peer configured with `esp32sim_ble_nearby`.
- `advertise.py` — GATT peripheral with one READ|WRITE characteristic. The
  built-in virtual controller connects to it after an advertisement, and the
  same script works against a real Bumble central over forwarded HCI.
- `build-vfs.sh [SOURCE.py] [OUT.bin]` — packs a 2 MiB LittleFS v2 image for
  the auto-created `vfs` partition at flash `0x200000` of the official
  `ESP32_GENERIC{,_C3,_C6}` v1.29.0 combined image.

Firmware and ELF are fetched/pinned by `tools/fetch-micropython-boards.sh`.
`tools/make-ble-symbols-elf.py` is the complementary tool for a **compiled
application**: it extracts the ten VHCI hook symbols into a 624-byte ELF that
`esp32sim_ble_virtual` accepts, which is what a browser runner can ship beside
a firmware image when the whole application ELF is too large.
