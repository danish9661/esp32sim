# BLE TX-power classic fixture

A Bluedroid (BLE-only) broadcaster for the classic ESP32 that exercises the
legacy `esp_ble_tx_power_set`/`esp_ble_tx_power_get` APIs and prints every
return code and readback as a deterministic `txpwr-classic:` line, then
advertises `esp32sim` with the Battery Service UUID `180f` on channels 37,
38 and 39 at a 100 ms interval. Nothing asserts on a TX-power result: the
lines record what the controller answered. Unlike `examples/ble-tx-power`
there is no real-controller ground truth for this chip (`--ble full` is
C3-only), so the expected values below are read from ESP-IDF **v5.5.4**
source, and the fixture's job is to prove the emulator's virtual controller
reproduces them in classic virtual mode.

The classic header (`components/bt/include/esp32/include/esp_bt.h` in IDF
v5.5.4) has **no enhanced APIs**: levels are 0..7 (`ESP_PWR_LVL_N12`=0 ..
`ESP_PWR_LVL_P9`=7, lines 385-392) and if no type is set the system uses
`ESP_PWR_LVL_P3` (5) for all types (lines 361-363). Its
`components/bt/controller/esp32/bt.c:1999` wrapper maps *every*
`ble_txpwr_set` failure to `ESP_ERR_INVALID_ARG` (0x102 = 258,
`components/esp_common/include/esp_err.h:26`) — a bad level, a bad type and
a CONN set with no link up all read back 258 here, where the C3 family
returns `ESP_FAIL` (-1) for a bad level / refused CONN and
`ESP_ERR_NOT_SUPPORTED` (0x106 = 262) for a bad type.

## Expected markers

```text
txpwr-classic: pre-init get_default=255 get_adv=255
txpwr-classic: begin controller_status=2
txpwr-classic: initial get_default=5 get_adv=5 get_scan=5 get_conn0=255
txpwr-classic: legacy set_default=N0 rc=0 get_default=4 get_adv=4 get_scan=4 get_conn0=255
txpwr-classic: legacy set_adv=N12 rc=0 get_adv=0
txpwr-classic: legacy set_adv=P9 rc=0 get_adv=7
txpwr-classic: legacy set_adv=P3 rc=0 get_adv=5
txpwr-classic: legacy set_bad_type rc=258 get_bad_type=255
txpwr-classic: legacy set_adv_bad_level8 rc=258 get_adv=5
txpwr-classic: legacy set_adv_bad_level_neg1 rc=258 get_adv=5
txpwr-classic: legacy set_conn0=P3 rc=258 get_conn0=255
txpwr-classic: end controller_status=2
txpwr-classic: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39
```

What the lines pin down:

- before controller init a get reads 255 (a pre-init *set* is not probed:
  its behaviour in the classic controller library is not recorded anywhere,
  as in `examples/ble-tx-power`);
- an untouched DEFAULT/ADV/SCAN reads P3 (5); setting DEFAULT moves the
  fallback for the still-unset ADV/SCAN, while a CONN slot never falls back
  and reads 255 with no link up;
- the level boundaries 0 (N12) and 7 (P9) both take; 8 and -1 are refused
  with `ESP_ERR_INVALID_ARG` and leave the stored level unchanged;
- a CONN set before any connection is refused with the same classic error
  code (the header: connection TX power "should only be set after the
  connection is established", `esp_bt.h`), and reads 255.

## Rebuild

ESP-IDF **v5.5.4** and its recommended toolchains (Xtensa ESP GCC
esp-14.2.0_20260121) for the `esp32` target:

```sh
. "$IDF_PATH/export.sh"   # IDF_TOOLS_PATH=~/.espressif-mpy on this host; the
                          # Xtensa bin dir may need adding to PATH by hand
rm -f sdkconfig
idf.py -B build-esp32 -DIDF_TARGET=esp32 build
```

`CONFIG_BTDM_CTRL_MODE_BLE_ONLY=y` (in [sdkconfig.defaults](sdkconfig.defaults))
keeps the controller in BLE mode, matching
`esp_bt_controller_enable(ESP_BT_MODE_BLE)`. Advertising uses raw data
(`esp_ble_gap_config_adv_data_raw`): the structured
`esp_ble_gap_config_adv_data` API rejects a lone 16-bit service UUID because
IDF v5.5.4 requires `service_uuid_len` to be a multiple of 16
(`components/bt/host/bluedroid/api/esp_gap_ble_api.c`).

`CONFIG_APP_REPRODUCIBLE_BUILD=y` and the fixed application version make the
images independent of the checkout path. The committed images in
`web/wasm/fw/public/` are `ble-tx-power-classic{,-bootloader,-ptable}.bin`
and `ble-tx-power-classic.symbols.elf`; licences are in
[ble-tx-power-classic-NOTICE.txt](../../web/wasm/fw/public/ble-tx-power-classic-NOTICE.txt).
Regenerate the symbols ELF with the chip's objcopy:

```sh
xtensa-esp32-elf-objcopy --only-keep-debug build-esp32/ble_tx_power_classic.elf sym.elf
xtensa-esp32-elf-objcopy --strip-debug sym.elf ble-tx-power-classic.symbols.elf
```

## Run

From the repository root, after `tools/fetch-rom-elfs.sh web/wasm/fw` (or with
`ESP32SIM_ROM_DIR` set):

```sh
P=web/wasm/fw/public
esp32sim --chip esp32 --board none --rom web/wasm/fw/esp32_rev300_rom.elf \
  --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/ble-tx-power-classic-bootloader.bin \
  --ptable $P/ble-tx-power-classic-ptable.bin \
  --app $P/ble-tx-power-classic.bin \
  --elf $P/ble-tx-power-classic.symbols.elf --ble --max-seconds 3
```

The `ble_tx_power_classic_virtual` test in `cli/tests/ble.rs` runs exactly
this and asserts every marker.

## Limits

- Virtual mode only: there is no classic full mode, so no real-controller
  comparison (the C3 full-mode ground truth that anchors the other
  TX-power fixtures does not exist for this chip).
- Broadcaster only: the CONN probes run with no link up. A CONN set/get on a
  live classic link is covered at the `TxPower` unit level
  (`esp-soc/src/ble/vhci.rs` tests), not by this firmware.
