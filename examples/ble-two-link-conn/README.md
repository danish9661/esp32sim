# BLE two-simultaneous-link fixture (ESP32-C3 full mode)

A NimBLE GATT server (Battery Service, connectable advertising as
`esp32sim-2link`) that **re-advertises after every connection completion**,
so a second central can connect while the first link stays up. On every
connect/disconnect it probes the CONN TX-power slots
(`esp_ble_tx_power_set_enhanced`/`get_enhanced`) of the affected handle and
of the other live handle, printing deterministic `twolink:` lines. It is the
guest-level proof that `--ble full` (the real C3 controller lib driven over
the LC registers/DMA) sustains two simultaneous links. Nothing asserts on a
TX-power result: the lines record what the controller answered.

The sdkconfig states the ESP-IDF v5.5.4 defaults explicitly:
`CONFIG_BT_CTRL_BLE_MAX_ACT=6` controller activities and
`CONFIG_BT_NIMBLE_MAX_CONNECTIONS=3`.

## Expected markers (full mode, two scripted connects, two disconnects)

```text
twolink: pre-connect get_enh_conn1=255 get_default=11
twolink: pre-connect set_enh_conn1=P6 rc=-1 get_enh_conn1=255
twolink: pre-connect set_default=N3 rc=0 get_default=7
twolink: advertising
twolink: connect n=1 status=0 handle=1
twolink: fresh handle=1 get_enh_conn=7 get_default=7
twolink: set_conn handle=1 rc=0 get_enh_conn=10
twolink: advertising
twolink: connect n=2 status=0 handle=2
twolink: fresh handle=2 get_enh_conn=7 get_default=7
twolink: set_conn handle=2 rc=0 get_enh_conn=10
twolink: other_slot handle=1 get_enh_conn=10
twolink: advertising
twolink: disconnected handle=1 reason=531
twolink: after-disconnect handle=1 get_enh_conn=255
twolink: survivor handle=2 get_enh_conn=10
twolink: disconnected handle=2 reason=531
twolink: after-disconnect handle=2 get_enh_conn=255
```

Handles 1 then 2 are the values the guest lib assigns and NimBLE reports
(printed, not assumed). Each fresh slot reads the DEFAULT fallback (7); the
slots are independent (`other_slot`/`survivor` keep their P6=10 while the
other link comes and goes); a dead handle's slot reads 255.

## Why the second central needs its own address

The guest ROM's advertising-end handler dedupes a CONNECT_IND by initiator
address: a second CONNECT_IND carrying the same InitA as the live link is
processed through `r_lld_adv_pkt_rx_connect_post` but never reaches
`r_lld_con_start`/`r_llc_start` (traces in the commit/evidence notes).
Scripted connects therefore each use a distinct initiator address
(02:00:00:00:00:01, :02, ...), as two real centrals would. This was verified
against two guests: this fixture and MicroPython's `advertise2.py` (whose
own board build additionally caps controller activities, so its second
CONNECT_IND lands in the same dedupe path).

## Rebuild

ESP-IDF **v5.5.4** (`IDF_PATH` at the checkout; `IDF_TOOLS_PATH=~/.espressif-mpy`
on the reference host):

```sh
. "$IDF_PATH/export.sh"
idf.py -B build-esp32c3 -DIDF_TARGET=esp32c3 build
```

Committed images: `web/wasm/fw/public/c3-ble-two-link-conn{,-bootloader,-ptable}.bin`;
licences in `ble-two-link-conn-NOTICE.txt` beside them.

## Run

```sh
cat > /tmp/twolink-script.txt <<'EOF'
1 ble connect
1.6 ble connect
4 ble disconnect
6.5 ble disconnect
EOF
P=web/wasm/fw/public
esp32sim-c3 --rom web/wasm/fw/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --no-dump \
  --bootloader $P/c3-ble-two-link-conn-bootloader.bin \
  --ptable $P/c3-ble-two-link-conn-ptable.bin \
  --app $P/c3-ble-two-link-conn.bin --ble full --ble-observe \
  --script /tmp/twolink-script.txt --max-seconds 10
```

The second connect is scripted promptly because the guest's
re-advertising window after a connection is finite (the same reason the
virtual-mode two-link probe connects immediately on the next advertising
report). The `ble_two_link_conn_c3_full` test in `cli/tests/ble.rs` runs
exactly this and asserts every marker.
