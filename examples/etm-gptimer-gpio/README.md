# ETM proof fixture (GPTimer alarm → GPIO toggle, GPIO edge → capture, MCPWM → GPTimer)

ESP-IDF v5.5.4 example for the Event Task Matrix model in `esp-periph/src/etm.rs`, adapted
from IDF's own tests (`components/esp_driver_gptimer/test_apps/gptimer/main/test_gptimer_etm.c`,
`components/esp_driver_mcpwm/test_apps/mcpwm/main/test_mcpwm_etm.c`). It prints one serial
marker per routing:

| Marker | Meaning | Expected |
| --- | --- | --- |
| `ETM_ALARM_TOGGLES <n>` | GPTimer 100 µs autoreload alarm → ETM → GPIO toggle, edges counted by ISR over 100 ms | ≈ 1000 |
| `ETM_CAPTURE <ticks>` | GPIO rising edge → ETM → GPTimer capture after a 500 ms software delay | ≈ 500000 |
| `ETM_MCPWM_MEASURE <ticks>` | MCPWM compare A/B → GPTimer start/stop over 100 ms at 1 MHz | ≈ 60000 (IDF tolerance ±1000/cycle-sum) |

Build and run (needs an ESP-IDF v5.5.4 toolchain):

```sh
. $IDF_PATH/export.sh
idf.py -C examples/etm-gptimer-gpio set-target esp32c6 build   # or esp32p4
./target/release/esp32sim-c6 --boot rom \
  --bootloader examples/etm-gptimer-gpio/build/bootloader/bootloader.bin \
  --ptable     examples/etm-gptimer-gpio/build/partition_table/partition-table.bin \
  --app        examples/etm-gptimer-gpio/build/etm_gptimer_gpio.bin
```

Note: in the environment this branch was written in there was no IDF Python venv or
riscv32-esp-elf 14.2 toolchain (`~/.espressif/python_env/idf5.5_py3.14_env` missing; only
PlatformIO's gcc 8.4 present), so this fixture was **not compiled** there. The equivalent
register-level routing is exercised natively by the unit tests that do run here:
`esp-periph/tests/etm.rs`, `esp32c6::periph::etm_tests` and `esp32p4::periph::etm_tests`
(alarm → toggle counts, edge → capture = 500, MCPWM TEZ → GPTimer stop, systimer compare →
GPIO set, disabled-channel no-op, unmodelled-channel warning flag).
