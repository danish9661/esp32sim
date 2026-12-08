# BLE TX-power fixture

A NimBLE broadcaster that exercises `esp_ble_tx_power_set`/`esp_ble_tx_power_get` and the
enhanced `esp_ble_tx_power_set_enhanced`/`esp_ble_tx_power_get_enhanced` APIs, printing every
return code and readback as a deterministic `txpwr:` line, then advertises `esp32sim` with the
Battery Service UUID `180f` on channels 37, 38 and 39 at a 100 ms interval. Nothing asserts on a
TX-power result: the lines record what the controller answered, so the same firmware is the
ground truth in C3 full mode (the guest's own controller) and the check in the virtual modes.

It builds for esp32c3, esp32s3 and esp32c6 from one tree (the target is not in
[sdkconfig.defaults](sdkconfig.defaults); pass `-DIDF_TARGET` per build). The peripheral role is
enabled alongside the broadcaster: without it a C6 build lets the linker garbage-collect
`ble_transport_to_ll_acl_impl`, which the C6 native virtual controller requires.

## Expected markers

```text
txpwr: pre-init get_default=255 get_adv=255
txpwr: begin controller_status=2
txpwr: initial get_default=11 get_adv=11 get_scan=11 get_conn0=255
txpwr: legacy set_adv=P9 rc=0 get_adv=11
txpwr: legacy set_default=N0 rc=0 get_default=8 get_scan=8 get_conn0=255
txpwr: legacy set_scan=P6 rc=0 get_scan=10
txpwr: legacy set_conn0=P12 rc=-1 get_conn0=255
txpwr: legacy set_bad_type rc=262 get_bad_type=255
txpwr: legacy set_adv_bad_level rc=-1 get_adv=11
txpwr: enh set_adv0=P12 rc=0 get_adv0=12 get_adv1=12 get_legacy_adv=12
txpwr: enh set_default=N3 rc=0 get_default=7 get_legacy_default=7
txpwr: enh set_scan=P9 rc=0 get_scan=11 get_legacy_scan=11 get_init=7
txpwr: enh set_init=N6 rc=0 get_init=6 get_scan=11
txpwr: enh set_conn0=P6 rc=-1 get_conn0=255 get_legacy_conn0=255
txpwr: enh set_bad_type rc=262 get_bad_type=255
txpwr: enh set_adv0_bad_level rc=-1 get_adv0=12
txpwr: end controller_status=2
txpwr: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39
```

Levels are `esp_power_level_t` indices (11 = P9 = +9 dBm, the Kconfig-seeded default on these
chips; 255 = `ESP_PWR_LVL_INVALID`; rc 262 = `ESP_ERR_NOT_SUPPORTED`, -1 = `ESP_FAIL`). What the
lines pin down, as the real C3 controller answers in full mode:

- before controller init a get reads 255 (a pre-init *set* faults in the guest library on C3 —
  observed in full mode — so the fixture never probes one; the virtual controller returns
  `ESP_FAIL` instead of reproducing the fault);
- an unset ADV/SCAN/INIT reads the DEFAULT slot, which reads P9 until set; a connection slot
  never falls back and cannot be set before a connection exists;
- the legacy and enhanced APIs share one table: enhanced ADV handle 0 is what legacy ADV reads,
  and ADV handles share a slot;
- invalid type (99) and out-of-range level (16) are refused without changing the stored level.

On ESP32-C6 the enhanced INIT type is aliased onto the SCAN slot (IDF v5.5.4
`components/bt/controller/esp32c6/bt.c`), so its two INIT lines read
`enh set_scan=P9 rc=0 get_scan=11 get_legacy_scan=11 get_init=11` and
`enh set_init=N6 rc=0 get_init=6 get_scan=6`. Everywhere else the markers are identical.

## Rebuild

ESP-IDF **v5.5.4** and its recommended toolchains (RISC-V GCC esp-14.2.0_20260121, Xtensa ESP
GCC esp-14.2.0_20260121):

```sh
. "$IDF_PATH/export.sh"
for chip in esp32c3 esp32s3 esp32c6; do
  rm -f sdkconfig
  idf.py -B build-$chip -DIDF_TARGET=$chip build
done
```

`CONFIG_APP_REPRODUCIBLE_BUILD=y` and the fixed application version make the images independent
of the checkout path. The committed images in `web/wasm/fw/public/` are
`{c3,s3,c6}-ble-tx-power{,-bootloader,-ptable}.bin`; licences are in
[ble-tx-power-NOTICE.txt](../../web/wasm/fw/public/ble-tx-power-NOTICE.txt). The `--elf` for the
virtual modes is `c3/s3-ble-tx-power.symbols.elf` (symbol table only, as for the candle) and
`c6-ble-tx-power.elf` (debug stripped; the C6 adapter also reads `esp_app_desc.idf_ver` from the
ELF, so its sections stay). Regenerate them with the chip's objcopy:

```sh
# riscv32-esp-elf-objcopy (c3, c6) / xtensa-esp32s3-elf-objcopy (s3)
objcopy --only-keep-debug build-<c3|s3>/ble_tx_power.elf sym.elf
objcopy --strip-debug sym.elf <chip>-ble-tx-power.symbols.elf
objcopy --strip-debug build-c6/ble_tx_power.elf c6-ble-tx-power.elf
```

## Run

From the repository root, after `tools/fetch-rom-elfs.sh web/wasm/fw` (or with
`ESP32SIM_ROM_DIR` set):

```sh
P=web/wasm/fw/public
# C3, real guest controller (ground truth) and virtual controller:
esp32sim-c3 --rom web/wasm/fw/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c3-ble-tx-power-bootloader.bin --ptable $P/c3-ble-tx-power-ptable.bin \
  --app $P/c3-ble-tx-power.bin --ble full --ble-observe --max-seconds 3
esp32sim-c3 --rom web/wasm/fw/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c3-ble-tx-power-bootloader.bin --ptable $P/c3-ble-tx-power-ptable.bin \
  --app $P/c3-ble-tx-power.bin --elf $P/c3-ble-tx-power.symbols.elf --ble --max-seconds 3
# S3 virtual:
esp32sim --rom web/wasm/fw/esp32s3_rev0_rom.elf --boot rom --board none --flash-mb 4 --no-dump \
  --console uart0 --bootloader $P/s3-ble-tx-power-bootloader.bin \
  --ptable $P/s3-ble-tx-power-ptable.bin --app $P/s3-ble-tx-power.bin \
  --elf $P/s3-ble-tx-power.symbols.elf --ble --max-seconds 3
# C6 native virtual:
esp32sim-c6 --rom web/wasm/fw/esp32c6_rev0_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c6-ble-tx-power-bootloader.bin --ptable $P/c6-ble-tx-power-ptable.bin \
  --app $P/c6-ble-tx-power.bin --elf $P/c6-ble-tx-power.elf --ble --max-seconds 3
```

The `ble_tx_power_*` tests in `cli/tests/ble.rs` run exactly these and assert every marker.
