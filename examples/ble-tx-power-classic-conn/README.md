# BLE TX-power classic connected-link fixture

A Bluedroid (BLE-only) GATT server for the classic ESP32 (Battery Service
`180f`, characteristic `2a19`, connectable advertising as `esp32sim`) that
exercises the legacy `esp_ble_tx_power_set`/`esp_ble_tx_power_get` CONN slots
on a **live** connection: on each `ESP_GATTS_CONNECT_EVT` it probes with the
HCI handle that event reports (`conn_handle`; the event also carries
`conn_id`, which here is 0 and is *not* the TX-power selector — the legacy
type is `ESP_BLE_PWR_TYPE_CONN_HDL<conn_handle>`), then probes again on
disconnect and on reconnect. Every result prints as a deterministic
`txpwr-classic-conn:` line. Nothing asserts on a TX-power result: the lines
record what the controller answered. This extends
`examples/ble-tx-power-classic` (a broadcaster whose CONN probes ran with no
link up; that fixture is unchanged) and mirrors `examples/ble-tx-power-conn`
(C3/S3/C6 NimBLE) for the classic chip.

There is no classic full mode, so there is no real-controller ground truth
for this chip. The expected values below are read from ESP-IDF **v5.5.4**
source, cross-checked against the C3 family's full-mode behaviour in
`examples/ble-tx-power-conn` where the classic wrapper differs only in the
error code:

- `components/bt/controller/esp32/bt.c:1999` — `esp_ble_tx_power_set` maps
  *every* `ble_txpwr_set` failure to `ESP_ERR_INVALID_ARG` (0x102 = 258,
  `components/esp_common/include/esp_err.h:26`): a bad level and a CONN set
  with no matching live link alike. `esp_ble_tx_power_get` (`bt.c:2008`)
  returns `ble_txpwr_get` directly.
- `components/bt/include/esp32/include/esp_bt.h:360-363,366-378,385-392` —
  connection TX power can only be set after the connection is established;
  `ESP_BLE_PWR_TYPE_DEFAULT` sets the power for types not set before; if none
  is set the system uses `ESP_PWR_LVL_P3` (5) for all types. CONN types are
  HDL0..HDL8 (0..8); levels are 0..7 (`ESP_PWR_LVL_N12`=0 .. `ESP_PWR_LVL_P9`=7).

## Expected markers

```text
txpwr-classic-conn: begin controller_status=2
txpwr-classic-conn: pre-connect get_default=5 get_conn1=255
txpwr-classic-conn: pre-connect set_default=N3 rc=0 get_default=3 get_conn1=255
txpwr-classic-conn: pre-connect set_conn1=P6 rc=258 get_conn1=255
txpwr-classic-conn: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39
txpwr-classic-conn: connect n=1 conn_id=0 conn_handle=1
txpwr-classic-conn: fresh get_conn=3 get_default=3
txpwr-classic-conn: set_conn=P6 rc=0 get_conn=6 get_default=3
txpwr-classic-conn: set_wrong_conn=2=P3 rc=258 get_wrong_conn=255 get_conn=6
txpwr-classic-conn: set_conn_bad_level8 rc=258 get_conn=6
txpwr-classic-conn: set_conn_bad_level_neg1 rc=258 get_conn=6
txpwr-classic-conn: set_conn=P9 rc=0 get_conn=7
txpwr-classic-conn: disconnected conn_id=0 reason=19
txpwr-classic-conn: after-disconnect get_conn=255 get_default=3
txpwr-classic-conn: after-disconnect set_conn=P3 rc=258 get_conn=255
txpwr-classic-conn: advertising name=esp32sim service=180f interval_units=160 channels=37,38,39
txpwr-classic-conn: connect n=2 conn_id=0 conn_handle=1
txpwr-classic-conn: fresh get_conn=3 get_default=3
txpwr-classic-conn: set_conn=P6 rc=0 get_conn=6 get_default=3
txpwr-classic-conn: set_wrong_conn=2=P3 rc=258 get_wrong_conn=255 get_conn=6
txpwr-classic-conn: set_conn_bad_level8 rc=258 get_conn=6
txpwr-classic-conn: set_conn_bad_level_neg1 rc=258 get_conn=6
txpwr-classic-conn: set_conn=P9 rc=0 get_conn=7
```

What the lines pin down:

- with no link up a CONN set fails with the classic 258 and reads 255, while
  DEFAULT reads the untouched P3 (5) until set to N3 (3) — chosen so a
  fallback read is distinguishable from the seeded default and from P6;
- on connection completion the unset CONN slot reads the DEFAULT fallback
  (3), a set on the live handle (1) takes and reads back without moving
  DEFAULT, handle 2 while handle 1 is up refuses (258 / 255) and does not
  disturb handle 1, bad levels (8 and -1) refuse leaving the stored level,
  and the boundary level P9 (7) still takes afterwards;
- after disconnect the slot reads 255 and refuses sets; a reconnected
  handle 1 reads the DEFAULT fallback again — the previous link's P9 does
  not survive. (`reason=19` is the virtual peer's / page responder's
  remote-user-terminated reason 0x13, printed as the decimal the host
  stack reports.)

## Modes run (all three give byte-identical markers)

| Mode | How the link is established | Why/notes |
|---|---|---|
| Virtual (CLI `--ble`) | built-in peer via `--script` `ble connect/disconnect/connect` | regression test `ble_tx_power_classic_conn_virtual` |
| Plain forwarded (WASM, page responder) | `ble-hci-classic-plain-proof.mjs` pattern: page-side responder in `ble-hci-controller.mjs` answers HCI, pushes LE Connection Complete (handle 1) on advertising enable and Disconnection Complete on demand | **preferred harness chosen**: it is the existing classic plain-mode proof path (§32 of OPENHW_INTEGRATION.md) and establishes a real HCI link against the guest host stack with the built-in controller answering nothing |
| Compat forwarded (WASM, mode 2) | same page-responder link events, built-in controller answers HCI commands | also run: the fix is in the shared forwarded-link tracking, and compat is the other classic forwarded mode |

The Bumble plain proof (`ble-hci-bumble-plain-proof.mjs esp32`) was not used
for this fixture: it is wired to the Arduino `esp32-ble-server` firmware and
its hard-coded GATT values. The page-responder pattern above exercises the
same forwarded-HCI path (including the page-correct `0x1004` answers classic
Bluedroid requires) with this fixture's own firmware.

### Bug this fixture exposed (fixed)

Before the fix, in plain **and** compat forwarded modes the markers read
`fresh get_conn=255`, `set_conn=P6 rc=258 get_conn=255` on a live link: the
guest saw the connection (`conn_handle=1`) but the emulator's TX-power hooks
keyed CONN slots by the built-in peer, which never connects while
forwarding. `Session` now observes the LE Connection Complete / Disconnection
Complete events actually delivered to the guest while forwarding and reports
that link (handle + epoch) to the hooks (`esp-soc/src/ble/peer.rs`,
`observe_forwarded`); unit test
`forwarded_connection_events_drive_the_live_handle_for_tx_power`. The classic
TX-power parameters themselves (levels 0..7, initial 5, all failures 258 in
`esp32/src/ble.rs`) needed no change.

## Rebuild

ESP-IDF **v5.5.4** and its recommended toolchains (Xtensa ESP GCC
esp-14.2.0_20260121) for the `esp32` target:

```sh
. "$IDF_PATH/export.sh"   # IDF_TOOLS_PATH=~/.espressif-mpy on this host; the
                          # Xtensa bin dir may need adding to PATH by hand
rm -f sdkconfig
idf.py -B build-esp32 -DIDF_TARGET=esp32 build
xtensa-esp32-elf-objcopy --only-keep-debug build-esp32/ble_tx_power_classic_conn.elf sym.elf
xtensa-esp32-elf-objcopy --strip-debug sym.elf ble-tx-power-classic-conn.symbols.elf
```

`CONFIG_BTDM_CTRL_MODE_BLE_ONLY=y` (in [sdkconfig.defaults](sdkconfig.defaults))
keeps the controller in BLE mode, matching
`esp_bt_controller_enable(ESP_BT_MODE_BLE)`. Advertising uses raw data
(`esp_ble_gap_config_adv_data_raw`) for the reason given in
`examples/ble-tx-power-classic`.

`CONFIG_APP_REPRODUCIBLE_BUILD=y` and the fixed application version make the
images independent of the checkout path. The committed images in
`web/wasm/fw/public/` are `ble-tx-power-classic-conn{,-bootloader,-ptable}.bin`
and `ble-tx-power-classic-conn.symbols.elf`; licences are in
[ble-tx-power-classic-conn-NOTICE.txt](../../web/wasm/fw/public/ble-tx-power-classic-conn-NOTICE.txt).

## Run

Virtual mode (the regression test runs exactly this):

```sh
cat > /tmp/txpwr-classic-conn-script.txt <<'EOF'
0.5 ble connect
2.5 ble disconnect
3.5 ble connect
EOF
P=web/wasm/fw/public
esp32sim --chip esp32 --board none --rom web/wasm/fw/esp32_rev300_rom.elf \
  --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/ble-tx-power-classic-conn-bootloader.bin \
  --ptable $P/ble-tx-power-classic-conn-ptable.bin \
  --app $P/ble-tx-power-classic-conn.bin \
  --elf $P/ble-tx-power-classic-conn.symbols.elf --ble \
  --script /tmp/txpwr-classic-conn-script.txt --max-seconds 6
```

Forwarded modes: adapt `wasm/openhw-probe/ble-hci-classic-plain-proof.mjs`
(plain) / `ble-hci-classic-proof.mjs` (compat) to this firmware — the runner
loads `wasm/openhw-probe/fw/esp32-ble-server/`, so stage this fixture's
`app.bin`/`app.elf`/`bootloader.bin`/`ptable.bin` there (rom.elf is the same
rev300 ELF), push `leConnectionComplete(0, 1)` when advertising enables,
push a Disconnection Complete (`04 05 04 00 01 00 13`) after the first
`set_conn=P9` line, and push Connection Complete again at the next
advertising enable. All `txpwr-classic-conn:` serial lines then match the
expected block above, in both plain and compat modes.

## Limits

- No classic full mode exists, so no real-controller comparison: expectations
  are IDF v5.5.4 source semantics (above), with the DEFAULT-fallback and
  wrong-handle behaviour cross-checked against the C3 family's real
  full-mode fixture. Whether the classic binary library's `ble_txpwr_get`
  for a disconnected CONN slot returns 255 (as modelled, and as C3 does) or
  the last level ("will not be affected", `esp_bt.h`) cannot be settled
  without classic silicon/controller ground truth.
- Single-link peer model: handle 1 is the only live handle; simultaneous
  links and handles > 8 (which the legacy API cannot name) are not probed —
  the fixture prints `handle_out_of_range` instead of aliasing a slot.
- The after-disconnect `reason=19` and `conn_id=0` values are the harness's,
  printed for completeness; the TX-power assertions do not depend on them.
