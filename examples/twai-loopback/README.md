# TWAI loopback fixture

IDF v5.5.4 `esp_driver_twai` firmware (`twai_new_node_onchip`) exercising the emulator's
TWAI model: a loopback + self-test round-trip (phase 1, must print `TWAI_LOOPBACK_OK`),
then a normal node sending OBD-II Mode 0x01 PID 0x0C requests on id 0x7DF every 250 ms
and answering requests it hears on id 0x7E8 (`TWAI_OBD_RESP`).

```sh
export IDF_TOOLS_PATH=$HOME/.espressif-mpy   # or your IDF tools root
. $HOME/esp-idf-v5.5.4/export.sh
idf.py -C examples/twai-loopback set-target esp32c6 build
idf.py -C examples/twai-loopback set-target esp32s3 build
```

Native run (C6 shown; the S3 binary runs on `--chip s3` the same way):

```sh
../../target/release/esp32sim-c6 --boot rom --flash-mb 4 \
  --bootloader build/bootloader/bootloader.bin --ptable build/partition_table/partition-table.bin \
  --app build/twai_loopback.bin --elf build/twai_loopback.elf --max-seconds 10
```

Two instances in one WASM page talk OBD through the CAN ABI: see
`wasm/openhw-probe/twai-two-instance-proof.mjs`.
