# What esp32sim Emulates

This page lists what the esp32sim engine emulates on each chip and what is
not emulated yet. The engine runs natively (CLI harness) and as WebAssembly
in the browser (`esp32sim-bridge.wasm`, consumed by the OpenHW Studio
frontend through `esp32sc-runner`). Board/host bridges, virtual parts and
the unified gateway between them are described in the frontend repo.

## Support matrix

✅ works (browser-cell evidence named below) · ⏳ modelled in the engine, no
browser cell yet · — not on this chip / not modelled

| | ESP32 | S3 | C3 | C6 | SC | CAM | C5 | S31 |
|---|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| CPU boot (mask ROM → bootloader → app) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⏳ | ⏳ |
| **Wireless and network** |  |  |  |  |  |  |  |  |
| Wi-Fi (2.4 GHz) | ✅ | ⏳ | ⏳ | ⏳ | ✅ | ✅ | ⏳ | ⏳ |
| Bluetooth LE | ✅ | ⏳ | ✅ | ⏳ | ✅ | ✅ | ⏳ | ⏳ |
| Thread / 802.15.4 | — | — | — | ⏳ | — | — | ⏳ | ⏳ |
| Ethernet | ⏳ | — | — | — | ⏳ | ⏳ | ⏳ | ⏳ |
| **Buses and storage** |  |  |  |  |  |  |  |  |
| UART · GPIO · timers · watchdogs | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⏳ | ⏳ |
| I2C master (bridge slaves + regfiles) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⏳ | ⏳ |
| SPI master | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⏳ | ⏳ |
| Bridge SPI slaves (MFRC522/NRF24/CC1101/MCP3008) | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ |
| SD card over SPI | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ✅ | ⏳ | ⏳ |
| SDMMC host | ⏳ | ⏳ | — | — | ⏳ | ✅ | ⏳ | ⏳ |
| USB Serial/JTAG | — | ⏳ | ⏳ | ⏳ | — | — | ⏳ | ⏳ |
| USB-OTG (device) | ⏳ | ⏳ | — | — | ⏳ | ⏳ | ⏳ | ⏳ |
| USB host | — | ⏳ | — | ⏳ | — | — | ⏳ | ⏳ |
| **Timing and analog** |  |  |  |  |  |  |  |  |
| LEDC (PWM) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⏳ | ⏳ |
| RMT TX → NeoPixel replay | ✅ | ⏳ | ⏳ | ⏳ | ✅ | ⏳ | ⏳ | ⏳ |
| RMT RX (guest receive peripheral) | ✅ | ⏳ | ⏳ | ⏳ | ✅ | ⏳ | ⏳ | ⏳ |
| PCNT | ✅ | ⏳ | — | ⏳ | ✅ | ⏳ | ⏳ | ⏳ |
| MCPWM | ⏳ | ⏳ | — | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ |
| I2S TX capture | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ |
| I2S RX stimulus (host→guest) | ⏳ | ⏳ | ⏳ | — | ⏳ | ⏳ | ⏳ | ⏳ |
| ADC one-shot | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⏳ | ⏳ |
| ADC continuous | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ |
| DAC | ✅ | — | — | — | ✅ | ✅ | ⏳ | ⏳ |
| Touch sensor | ⏳ | ⏳ | — | — | ⏳ | ⏳ | ⏳ | ⏳ |
| TWAI (CAN) | ✅ | ⏳ | ⏳ | ⏳ | ✅ | ⏳ | ⏳ | ⏳ |
| **Display and camera** |  |  |  |  |  |  |  |  |
| Camera (DVP) | — | ⏳ | — | — | — | ✅ | ⏳ | ⏳ |
| LCD (i80, RGB) | ⏳ | ⏳ | — | — | ⏳ | ⏳ | ⏳ | ⏳ |
| **Security** |  |  |  |  |  |  |  |  |
| AES · SHA · RSA | ✅ | ⏳ | ⏳ | ⏳ | ✅ | ⏳ | ⏳ | ⏳ |
| Flash encryption | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ | ⏳ |
| **Memory and low power** |  |  |  |  |  |  |  |  |
| PSRAM | ⏳ | ⏳ | — | — | ⏳ | ⏳ | ⏳ | ⏳ |
| Sleep (light/deep, timer wake) | ✅ | ⏳ | ⏳ | ⏳ | ✅ | ⏳ | ⏳ | ⏳ |
| LP / ULP core | ⏳ | — | — | ⏳ | ⏳ | — | ⏳ | ⏳ |

SC is the ESP32-SC board type: it boots the same classic silicon through the
same bridge (see `tests/e2e/esp32sim-chips.spec.js`, family `openhw-esp32sc`),
so SC inherits the classic column. CAM is the classic-based camera board.
C5 and S31 columns are all ⏳: no browser-cell evidence exists for either chip yet.

## Chips

| Chip | CPU | Notes |
|------|-----|-------|
| ESP32 | Xtensa LX6, dual-core, 240 MHz | Wi-Fi, BLE, Ethernet model, SDMMC, PSRAM model, LEDC, RMT, PCNT, MCPWM, I2S, TWAI, DAC, crypto accelerators. No USB-OTG device model and no touch/LP-core model in the classic crate (see limitations). |
| ESP32-S3 | Xtensa LX7, dual-core, 240 MHz | USB-Serial/JTAG and USB-OTG models exist in `esp32s3`; PSRAM quad/octal model present. Browser radio cells are proven in the clone evidence, not yet in the frontend suite. |
| ESP32-C3 | RISC-V RV32IMC, single-core, 160 MHz | No DAC (not on silicon). BLE virtual controller works in the browser (`esp32sc-ble.spec.js`). I2S TX capture returns empty by design in `esp32c3` (documented in the chips spec). |
| ESP32-C6 | RISC-V RV32IMAC + LP core, 160 MHz | Wi-Fi 6 and 802.15.4 models present in `esp32c6`; browser cells pending. No DAC. |
| ESP32-SC | Xtensa LX6 (classic) | Same engine silicon as ESP32 classic via the `openhw-esp32sc` board type. |
| ESP32-CAM | Xtensa LX6 (classic) + camera | DVP camera DMA/FIFO models (`camera_dma`, `camera_fifo`) plus SD-over-SPI; proven by the `esp32-cam-*` specs. |
| ESP32-C5 | RISC-V RV32IMAC, single-core | ⏳ No engine crate yet (no `esp32c5` in this tree, no bridge board routing). Arduino core can build C5 firmware (`esp32:esp32:esp32c5`); engine work = new crate cloned from `esp32c6` with C5 memory map/clocks/radio. All matrix cells ⏳ until that lands. |
| ESP32-S31 | RISC-V RV32IMAFC, dual-core | ⏳ Engine crate present (`esp32s31`, workspace member, wasm board routing `esp32s31`/`s31`, CLI `--chip s31`) but no browser proof cell yet; frontend board type not registered. Proof path: standalone CLI boot (needs IDF/PIO-built images — no Arduino S31 board in the installed core). |

Every chip starts the way a real chip does: mask ROM, second-stage
bootloader, then the application. ROM images are loaded through
`esp32sim_load` / `esp32sim_load_at` (bounds-checked `Result` paths).

## Wireless and networking

- **Wi-Fi**: in the browser build the firmware talks to the OpenHW unified
  gateway (opt-in per board via the `gateway` attribute). Scan, join and
  HTTP-through-NAT are proven (`lib-wifi-scan`, `lib-wifi-join-http` sweep
  cells; `esp32-wifi-gateway.spec.js`). The gateway endpoint itself does
  not terminate TCP at 192.168.4.1 — internet egress works through NAT.
- **Bluetooth LE**: classic Bluedroid works through the backend compile
  path (`esp32sc-ble.spec.js`, `esp32sc-ble-hci.spec.js`). Browser-compile
  of Bluedroid sketches currently fails at link (`IRAM0 segment data does
  not fit`) — see remaining work. C3 uses the built-in virtual BLE
  controller in the browser.
- **802.15.4 / Thread (C6)**: radio models exist (`esp32c6`, runner
  `radio154` relays); no browser Thread cell yet.

## Buses and storage

- **UART**: console plus host-injected input (`esp32sim_in_text`/`in_bin`);
  every sweep cell asserts on serial.
- **GPIO**: engine output edges are drained per slice into host models
  (cycle-stamped), so bit-banged receivers (TM1637, WS2812-by-wire,
  OneWire) see ordered edges; responder parts (DHT22, DS18B20, HC-SR04,
  IR receiver) schedule pin drives through the runner's cycle queue and
  slices are capped at the next due target for exact timing.
- **I2C**: controller-framed transactions replay into host models;
  register-file slaves are answered synchronously in-engine from a
  per-tick shadow (no staged-reply lag). MCP-agent-owned staged-reply
  work is merged upstream of this branch; this tree builds on it.
- **SPI**: two GP-SPI hosts. Displays use framed transactions with
  engine-stamped DC levels (per-transfer attribution, not heuristics).
  Register-read slaves (MFRC522, NRF24L01, CC1101, MCP3008, SD card) are
  answered synchronously in-engine (`esp32sim_bridge_spi_slave_set`),
  because staged JS replies lag a tick behind the guest and break
  register protocols. Guest-controlled allocation sizes in the slaves
  are capped (SD image ≤ 64 MiB computed in u64; FIFOs ≤ 4096).
- **SD**: SPI-mode card state machine in-engine (CMD0/8/17/24/41/55/58,
  CRC7/CRC16, data tokens); SDMMC host model present for classic/S3.
- **RMT**: TX completions are captured at the board callback as decoded
  WS2812 data bits (`esp32sim_bridge_rmt_take`) and replayed onto DIN
  pins with standard timings, so Adafruit_NeoPixel-via-RMT frames reach
  host models.

## Timing and analog

- **LEDC/PWM**: host models read frequency/duty from the bridge
  (`esp32sim_bridge_pwm_*`); servo/LED cells pass in the sweep.
- **ADC**: one-shot reads take the host-solved pin voltage
  (`esp32sim_bridge_adc_set`); potentiometer cells pass on classic and
  on S3/C3/C6 (chips spec). Continuous mode is modelled in-engine;
  browser cell pending.
- **I2S**: classic `audio()` returns unit-0 TX PCM bank (S3 pattern) and
  `bridge_i2s_take` pins it (`keep_audio`, cumulative-from-zero contract);
  RX stimulus enters through `i2s_input`. Classic TX *capture* is not yet
  wired (no OUTLINK consumption in the classic crate — see remaining
  work #15); S3 captures via GDMA-out completion. C3/C6 `audio()` is
  empty by design — documented in `esp32sim-chips.spec.js`.
- **PCNT/TWAI**: classic covered by `esp32-pcnt.spec.js` and
  `esp32-twai.spec.js` / `esp32-twai-tx.spec.js`.

## Display and camera

- **SPI displays** (ILI9341, ST7735, Nokia 5110, MAX7219, e-paper):
  framed SPI + stamped DC + CS-persist command state. Proven by
  `iso-ili9341`, `iso-st7735`, `iso-nokia5110`, `iso-max7219`,
  `epaper-tm1637` cells.
- **Camera (CAM)**: DVP capture path proven by `esp32-cam-*` specs
  (still/PPM output cells). S3 camera model present, browser cell pending.

## Security

- **Crypto accelerators**: AES/SHA/RSA models in `esp32/src/crypto.rs`;
  covered by `esp32-hash-crc.spec.js`.
- **Host bridge hardening**: all bridge ABI entry points validate
  host/pin/kind ranges and return error codes instead of panicking; the
  bridge contains no `unwrap`/`expect` on guest-controlled paths.
  Firmware loading (`esp32sim_load`, `esp32sim_load_at`) is
  `Result`-based with checked flash bounds. The runner uses no
  `eval`/`Function`/dynamic import on firmware-controlled data, and the
  worker's sandbox injection keeps built-in logic classes authoritative
  over dynamically supplied `logicCode` copies.
- **Flash encryption**: model present upstream; not re-verified in the
  browser this pass.

## Low power

Classic light/deep sleep with RTC-timer (and GPIO in light sleep) wake is
modelled (`esp32/src/sleep.rs`, `esp32-wdt-sleep.spec.js`). LP/ULP cores
are not modelled on classic; C6 LP-core model exists in-engine, browser
cell pending.

## Known limitations and remaining work

The 19 items that were BLOCKED in the first classic catalog pass
(159 types), with current status. "Tonight" = the 2026-12-12 verification
batch on `test/esp32-engfixes`.

| # | Item | Status |
|---|------|--------|
| 1 | iso-ili9341 guest stall (tight sketch) | DC stamps were never registered (bare-`w` ReferenceError in `wireBusBridges`, swallowed). Fixed in runner `59bedd98`; tight-sketch proof pending tonight (probe4). |
| 2 | iso-st7735 DC attribution | FIXED — CS-persist command state + DC carry (emu `cd3023d`, runner `4d5226e3`). |
| 3 | spi-c MFRC522 MISO (VersionReg 0xFF) | Synchronous slave implemented (`d8435115`) but dispatch stayed on the lagged JS queue 2026-12-12 (CS mask miss); single-candidate fallback (`0856f9c0`) — re-proof pending. |
| 4 | spi-c NRF24L01 STATUS/CONFIG | Same dispatch path as #3; re-proof pending with fallback. |
| 5 | spi-c CC1101 MARCSTATE | Same dispatch path as #3; re-proof pending with fallback. |
| 6 | iso-mcp3008 SAR conversion | PASS — `iso-mcp3008` browser cell (code 620 = ch2 2.0V/3.3V), re-verified 2026-12-12. |
| 7 | sd-spi block-phase lag (CMD17/24) | FAIL (re-confirmed 2026-12-12: R58 idle, DR:FF, TOK:5 late) — slave not dispatched; fallback fix `0856f9c0`, re-proof pending. |
| 8 | SD wild-write host safety | FIXED in code — u64 sector math + 64 MiB cap (`69af8418`); `sd-cap` cell re-proof pending with fallback (cell itself failed on lag, no trap observed). |
| 9 | epaper-tm1637 TM1637 bytes lost | FIXED (digits) — release-edge synthesis (`7a7687ee`) restored the ACK-slot DIO edge: `iso-tm1637` PASS and epaper digits [63,6,91,79] correct (2026-12-12). Remaining assert in the combined cell: EPD `ramPointer` expected 4736 got 0 — synth-CS-deassert mid-transfer gating (runner guard `156f7b5a`), re-proof pending. |
| 10 | onewire-dht: DHT22 timeout | OPEN — `DHT_NOHDR` (2026-12-12). Root cause identified: guest bus release (OE fall) emitted no edge, so the wake-measure never saw the rising edge. Release-edge synthesis `7a7687ee`; re-proof pending. |
| 11 | onewire-dht: DS18B20 reads 0x00 | OPEN — presence/init OK (`INIT_TX:1 INIT_RX:1`), data slots return 0x00. Same release-edge fix; re-proof pending. |
| 12 | hc-sr04 echo width (SR:1) | FIXED — `hc-sr04` PASS 2026-12-12 (SR:5800 ×16, echoWidthsUs all 5800) via cycle-accurate slice capping (`e023a8eb`). |
| 13 | ir-receiver NEC replay | FIXED — `ir-receiver` PASS 2026-12-12 (IR_LEAD:9000,4500, IR_HEX:E0E040BF, 67 edges) via scheduled edge replay (`e023a8eb`). |
| 14 | neopixel-rmt (RMT TX dropped) | FIXED — `neopixel-rmt` PASS 2026-12-12 (ring+matrix pixels latched via RMT capture + DIN replay, `53685568`/`d756c89b`). |
| 15 | i2s-audio (TX tap zero frames) | IMPLEMENTED, proof pending — classic OUTLINK walk added in `i2s_step` (descriptor consume + left-sample decode + `capture()`, OUT_EOF on suc_eof) with TX_CONF forwarding in `sync()`. Pre-fix cell evidence: guest `ENABLE:1 / I2S_FRAMES_SENT`, host `totalFrameCount=0` (classic crate had no `capture()` caller; S3-only GDMA path). C3/C6 `audio()` empty by design (unchanged). |
| 16 | lib-wifi-scan (gateway) | FIXED — gateway opt-in (`gateway:'1'` board attr) + gateway on :5099; scan/join/HTTP pass. |
| 17 | lib-ble browser compile | OPEN — browser toolchain link fails `IRAM0 segment data does not fit` for Bluedroid; backend path green (`esp32sc-ble.spec.js`). Partition/linker investigation required. |
| 18 | lib-webserver browser compile | PARTIAL — siblings resolved (FS+Hash); browser build blocked by core `Network.h` duplicate-symbol conflict (documented, unchanged). |
| 19 | USB on classic (USB-OTG device) | N-A-BY-SILICON(engine scope) — the classic crate has no USB module at all (`esp32/src` module list; `usb_host` in esp-soc serves other chips). Missing piece: an `esp32/src/usb.rs` USB-OTG device model. Not a runner bug; escalate as engine-scope work. |

Also open, outside the 19: `lib-prefs-spiffs-sd` SD-library readback lag
(`SD_LIB_OK:0` in browser mode; raw SPI-SD path is item 7), and the
variant browser cells marked ⏳ in the matrix (S3/C3/C6 radio, I2S RX,
MCPWM, LCD, PSRAM, LP core).

## Build and test

Engine (from this repo root):

```sh
. ./tools/wasm-rustflags.sh
CARGO_BUILD_JOBS=2 cargo build --release --target wasm32-unknown-unknown -p esp32sim-wasm
cp target/wasm32-unknown-unknown/release/esp32sim_wasm.wasm wasm/esp32sim-bridge.wasm
```

Then mirror the binary byte-identical to the frontend locations
(`public/wasm/`, `src/engines/esp32sim/`,
`public/vendor/board-engines/esp32sim/`) and update the pin in
`tests/e2e/esp32sim-chips.spec.js`. Never commit a binary whose sha256
differs across locations.

Tests: `cargo test --release --workspace -- --include-ignored --skip external_`
(native), plus the frontend Playwright suites (`esp32-catalog-sweep`,
`esp32sim-chips`, `esp32-cam-*`, `esp32-dht22`, `esp32-onewire`,
`esp32-i2s-tx`, `esp32-ili9341`, …) against vite :5218.

## Version

- Branch: `test/esp32-engfixes` (local only, no push).
- Bridge WASM sha256: pinned in the frontend chips spec
  (`PINNED_WASM_SHA256`); update both together.
- Last updated: 2026-12-12 (verification batch in progress; rows marked
  "proof pending tonight" flip on evidence).
