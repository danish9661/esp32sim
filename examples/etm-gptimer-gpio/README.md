# ETM proof fixture (GPTimer alarm → GPIO toggle, GPIO edge → capture, MCPWM → GPTimer)

ESP-IDF v5.5.4 example for the Event Task Matrix model in `esp-periph/src/etm.rs`, adapted
from IDF's own tests (`components/esp_driver_gptimer/test_apps/gptimer/main/test_gptimer_etm.c`,
`components/esp_driver_mcpwm/test_apps/mcpwm/main/test_mcpwm_etm.c`). It prints one serial
marker per routing:

| Marker | Meaning | Expected (C6, observed) |
| --- | --- | --- |
| `ETM_ALARM_TOGGLES <n>` | GPTimer 100 µs autoreload alarm → ETM → GPIO toggle, edges counted by ISR over 100 ms | 1000 exactly |
| `ETM_CAPTURE <ticks>` | GPIO rising edge → ETM → GPTimer capture after a 500 ms software delay | 500000 exactly |
| `ETM_MCPWM_MEASURE <ticks>` | MCPWM compare A/B → GPTimer start/stop over 100 ms at 1 MHz | 54000 = 9 clean 6000-tick windows (the emulator's MCPWM compare latches at the first wrap, so the first partial window does not accumulate; IDF's ±1000 tolerance assumes silicon latch-at-start) |

On the P4 the same build (with the rev3 mask ROM, below) prints 555 / 277778 / 30000: every
GPTimer-derived number scales by exactly 5/9, because this emulator's timer groups count APB
ticks (40 MHz on the P4) while IDF programs the prescaler for its selected GPTimer clock
source. The routing is unaffected — toggles, capture and the nine MCPWM windows are all exact
at the scaled rate. That scaling predates ETM and applies to plain GPTimer counting too.

Build and run (needs an ESP-IDF v5.5.4 toolchain):

```sh
. $IDF_PATH/export.sh
idf.py -C examples/etm-gptimer-gpio set-target esp32c6 build   # or esp32p4
./target/release/esp32sim-c6 --boot rom \
  --bootloader examples/etm-gptimer-gpio/build/bootloader/bootloader.bin \
  --ptable     examples/etm-gptimer-gpio/build/partition_table/partition-table.bin \
  --app        examples/etm-gptimer-gpio/build/etm_gptimer_gpio.bin
# P4 (IDF 5.5.4's P4 build targets rev >= 3, so it needs that mask ROM):
./target/release/esp32sim-p4 --boot rom --rom <dir>/esp32p4_rev300_rom.elf \
  --bootloader examples/etm-gptimer-gpio/build/bootloader/bootloader.bin \
  --ptable     examples/etm-gptimer-gpio/build/partition_table/partition-table.bin \
  --app        examples/etm-gptimer-gpio/build/etm_gptimer_gpio.bin
```

Verified by running both builds (IDF v5.5.4, gcc 14.2): C6 prints the table's values exactly,
the P4 the 5/9-scaled ones. The same routings are also pinned without firmware by
`esp-periph/tests/etm.rs`, `esp32c6::periph::etm_tests` and `esp32p4::periph::etm_tests`
(alarm → toggle counts, edge → capture = 500, MCPWM TEZ → GPTimer stop, systimer compare →
GPIO set, disabled-channel no-op, unmodelled-channel warning flag). The fixture's `build/`
output directory is not committed.
