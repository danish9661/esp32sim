# BLE TX-power connected-link fixture

A NimBLE GATT server (Battery Service, connectable advertising as
`esp32sim-tx`) that exercises the CONN TX-power slots of
`esp_ble_tx_power_set`/`esp_ble_tx_power_get` and the enhanced
`esp_ble_tx_power_set_enhanced`/`esp_ble_tx_power_get_enhanced` APIs on a real
connection completion, printing every return code and readback as a
deterministic `txpwr-conn:` line. The same probes run on disconnect (where no
CONN slot may be set or read) and again on a reconnect (whose fresh slot must
not inherit the previous link's level). Nothing asserts on a TX-power result:
the lines record what the controller answered, so the same firmware is the
ground truth in C3 full mode (the guest's own controller) and the check in the
virtual modes. This extends `examples/ble-tx-power`, which could only probe
CONN slots with no link up.

It builds for esp32c3, esp32s3 and esp32c6 from one tree (the target is not in
[sdkconfig.defaults](sdkconfig.defaults); pass `-DIDF_TARGET` per build).

## Expected markers

```text
txpwr-conn: pre-connect get_default=11 get_enh_conn1=255 get_legacy_hdl1=255
txpwr-conn: pre-connect set_enh_conn1=P6 rc=-1 get_enh_conn1=255
txpwr-conn: pre-connect set_default=N3 rc=0 get_default=7 get_enh_default=7
txpwr-conn: advertising name=esp32sim-tx service=180f conn_mode=undirected interval_units=160
txpwr-conn: connect n=1 status=0 handle=1
txpwr-conn: fresh handle=1 get_enh_conn=7 get_legacy_conn=7 get_default=7
txpwr-conn: enh set_conn=P6 rc=0 get_enh_conn=10 get_legacy_conn=10
txpwr-conn: legacy set_conn=P12 rc=0 get_enh_conn=12 get_legacy_conn=12
txpwr-conn: enh set_wrong_conn=2=P9 rc=-1 get_wrong_conn=255 get_conn=12
txpwr-conn: enh set_conn_bad_level rc=-1 get_conn=12
txpwr-conn: legacy set_conn_bad_level rc=-1 get_legacy_conn=12
txpwr-conn: disconnected handle=1 reason=531
txpwr-conn: after-disconnect get_enh_conn=255 get_legacy_conn=255 get_default=7
txpwr-conn: after-disconnect set_enh_conn=P9 rc=-1 get_enh_conn=255
txpwr-conn: advertising name=esp32sim-tx service=180f conn_mode=undirected interval_units=160
txpwr-conn: connect n=2 status=0 handle=1
txpwr-conn: fresh handle=1 get_enh_conn=7 get_legacy_conn=7 get_default=7
txpwr-conn: enh set_conn=P6 rc=0 get_enh_conn=10 get_legacy_conn=10
txpwr-conn: legacy set_conn=P12 rc=0 get_enh_conn=12 get_legacy_conn=12
txpwr-conn: enh set_wrong_conn=2=P9 rc=-1 get_wrong_conn=255 get_conn=12
txpwr-conn: enh set_conn_bad_level rc=-1 get_conn=12
txpwr-conn: legacy set_conn_bad_level rc=-1 get_legacy_conn=12
```

(Identical on C3 full, C3/S3/C6 virtual — all 22 lines match byte for byte as
of this fixture. `handle=1` and `wrong=2` are the values NimBLE reports/the
fixture derives, printed explicitly so a different allocation would show.)

What the lines pin down, as the real C3 controller answers them in full mode:

- with no link up a CONN set fails (`rc=-1`) and a CONN get reads 255, for both
  APIs (the fixture sets DEFAULT to N3 first, so a fallback read is
  distinguishable from the seeded P9);
- on connection completion the unset CONN slot reads the DEFAULT fallback (7),
  the enhanced and legacy APIs share the slot (legacy `CONN_HDL1` is handle 1),
  and a bad level is refused without changing it;
- a CONN slot is keyed by the live connection handle: handle 2 while handle 1
  is up refuses the set (`rc=-1`) and reads 255, and does not disturb handle 1;
- after disconnect the slot reads 255 / refuses sets, and a reconnected
  handle 1 reads the DEFAULT fallback again — the previous link's P12 does not
  survive.

No pairing/encryption is forced: the probes run at connection completion (the
point IDF's header allows CONN sets: "only be set after connection
completed"), which is what both the virtual peer and the full-mode central
establish here. A `BLE_GAP_EVENT_ENC_CHANGE` would print a `txpwr-conn:
enc_change` line if a central encrypted; neither harness does.

## Rebuild

ESP-IDF **v5.5.4** and its recommended toolchains (RISC-V GCC esp-14.2.0_20260121,
Xtensa ESP GCC esp-14.2.0_20260121):

```sh
. "$IDF_PATH/export.sh"   # IDF_TOOLS_PATH=~/.espressif-mpy on this host; the
                          # Xtensa bin dir may need adding to PATH by hand
for chip in esp32c3 esp32s3 esp32c6; do
  rm -f sdkconfig
  idf.py -B build-$chip -DIDF_TARGET=$chip build
done
```

`CONFIG_APP_REPRODUCIBLE_BUILD=y` and the fixed application version make the
images independent of the checkout path. The committed images in
`web/wasm/fw/public/` are `{c3,s3,c6}-ble-tx-power-conn{,-bootloader,-ptable}.bin`;
licences are in
[ble-tx-power-conn-NOTICE.txt](../../web/wasm/fw/public/ble-tx-power-conn-NOTICE.txt).
The `--elf` for the virtual modes is `c3/s3-ble-tx-power-conn.symbols.elf`
(symbol table only, as for the candle) and `c6-ble-tx-power-conn.elf` (debug
stripped; the C6 adapter also reads `esp_app_desc.idf_ver` from the ELF, so its
sections stay). Regenerate them with the chip's objcopy:

```sh
# riscv32-esp-elf-objcopy (c3, c6) / xtensa-esp32s3-elf-objcopy (s3)
objcopy --only-keep-debug build-<c3|s3>/ble_tx_power_conn.elf sym.elf
objcopy --strip-debug sym.elf <chip>-ble-tx-power-conn.symbols.elf
objcopy --strip-debug build-c6/ble_tx_power_conn.elf c6-ble-tx-power-conn.elf
```

## Run

From the repository root, after `tools/fetch-rom-elfs.sh web/wasm/fw` (or with
`ESP32SIM_ROM_DIR` set). The connect/disconnect/reconnect is driven by a
`--script` file (the built-in virtual peer in virtual modes, the built-in
central observer in C3 full mode):

```sh
cat > /tmp/txpwr-conn-script.txt <<'EOF'
0.5 ble connect
2.5 ble disconnect
3.5 ble connect
EOF
P=web/wasm/fw/public
# C3, real guest controller (ground truth) and virtual controller:
esp32sim-c3 --rom web/wasm/fw/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c3-ble-tx-power-conn-bootloader.bin --ptable $P/c3-ble-tx-power-conn-ptable.bin \
  --app $P/c3-ble-tx-power-conn.bin --ble full --ble-observe \
  --script /tmp/txpwr-conn-script.txt --max-seconds 6
esp32sim-c3 --rom web/wasm/fw/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c3-ble-tx-power-conn-bootloader.bin --ptable $P/c3-ble-tx-power-conn-ptable.bin \
  --app $P/c3-ble-tx-power-conn.bin --elf $P/c3-ble-tx-power-conn.symbols.elf --ble \
  --script /tmp/txpwr-conn-script.txt --max-seconds 6
# S3 virtual:
esp32sim --rom web/wasm/fw/esp32s3_rev0_rom.elf --boot rom --board none --flash-mb 4 --no-dump \
  --console uart0 --bootloader $P/s3-ble-tx-power-conn-bootloader.bin \
  --ptable $P/s3-ble-tx-power-conn-ptable.bin --app $P/s3-ble-tx-power-conn.bin \
  --elf $P/s3-ble-tx-power-conn.symbols.elf --ble \
  --script /tmp/txpwr-conn-script.txt --max-seconds 6
# C6 native virtual:
esp32sim-c6 --rom web/wasm/fw/esp32c6_rev0_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c6-ble-tx-power-conn-bootloader.bin --ptable $P/c6-ble-tx-power-conn-ptable.bin \
  --app $P/c6-ble-tx-power-conn.bin --elf $P/c6-ble-tx-power-conn.elf --ble \
  --script /tmp/txpwr-conn-script.txt --max-seconds 6
```

The `ble_tx_power_conn_*` tests in `cli/tests/ble.rs` run exactly these and
assert every marker.
