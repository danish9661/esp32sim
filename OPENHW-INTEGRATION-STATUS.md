# OpenHW ESP32 Integration Status

Handoff snapshot for main-session integration. Branch everywhere:
`test/esp32-engfixes`. Local commits only — nothing pushed, nothing merged.

## HEAD commits per repo

| Repo (worktree) | HEAD | Notable recent commits |
|---|---|---|
| wt-esp32-eng (this repo) | `8d9aa616` | `5fe21376` CS-assertion framing; `b09ff55d` MFRC522 OOB panic fix; `be82e91f` per-change GPIO stamps; `759793a6` I2S TX_START translation; `d72db4be` I2S RX-gate fix; `9122a04e` consume-offset I2S take; `d5fdf00d` RMT TX edges; `3fa8b954` S3 SPI pins copy; `69af8418` SPI slave allocation caps |
| wt-esp32 (frontend) | `565cc417` | `576daedd` both-hosts SPI registration; `e5297f97`/`ac0cac31` OneWire dispatch in edge drain; `356c75a3` `_boardPinOf`; `105d77f9`+`eda4f72a` watchdog v5/v4; diagnostics TEMP (see below) |
| wt-esp32-emu (emulator) | `c4f665a` | `_boardPinOf` adoption (DHT/OneWire); stamp-anchored scheduling `3d17cdf` |

## Integrated-to-md status

- Frontend wasm mirrors on disk in wt-esp32 (`public/wasm/`,
  `src/engines/esp32sim/`, `public/vendor/board-engines/esp32sim/`) are
  sha256 `2165ce9496cb8fb7b7ed3721e9b25182539a18828b5fadb39a7d1ddc824e0ad2`,
  byte-identical to eng `wasm/esp32sim-bridge.wasm` and the run26 build
  artifact. Chips spec pin updated to match (`565cc417`).
- **Not merged to frontend `md`.** Earlier mirror `bae8a5c1…` (run8) was
  superseded by `2165ce94…` (run26). Engine source HEAD (`5fe21376` +
  checkpoint `8d9aa616`) is **ahead of the built binary**: CS-assertion
  framing (`5fe21376`) and the OUTLINK counter repurpose are committed
  but not yet rebuilt/mirrored. Rebuild + mirror + repin is resume step 1.
- TEMP diagnostics still in tree (strip after diagnoses close):
  engine `[spidbg]`/`[sdbyte]`/`[i2stake]`/`[i2sentry]` logs + counters;
  runner `[slavereg]`/`[dcset]`/`[dcstamp]`/`[i2sdrv]`/`[tickbridge]`
  warns + hostLog/drainOut echoes; base `[owdisp]`/`[owentry]` warns.

## Working & proven

First-pass classic catalog sweep (159 types): 96 PASS incl. host,
19 BLOCKED, 44 N-A. This session closed/confirmed:

- **SPI synchronous slaves** (MFRC522/NRF24/CC1101/MCP3008/SD in-engine):
  SD proven end-to-end — `sd-spi` SD_BAD:0, `sd-cap` SDCAP_OK +
  SD_BAD:0 (wild CMD24 0xFFFFFFFF handled, u64-capped image).
  MFRC522 proven (VersionReg 0x92 ×2 in spi-c serial; boot trap was an
  OOB panic in slave init, fixed `b09ff55d`). NRF24 CONFIG/CFG reads
  correct; CC1101 MARCSTATE still FF (CS-framing fix `5fe21376` built
  next round should close it — same idx-reset mechanism proven on NRF
  CFG2 path's sibling read).
- **DC stamps**: both-hosts registration (`576daedd`) fixed the
  silent host=1 mis-derivation; stamps now 157/157 in probe4,
  tight-sketch ILI9341 writeCount=2399 (was 0). iso-ili9341 ✓.
- **Edge scheduling**: IR receiver ✓ (NEC 9000/4500, 67 edges),
  HC-SR04 ✓ (5800µs stable), TM1637 ✓ (digits [63,6,91,79]; release-edge
  synthesis `7a7687ee` was the key), e-paper ✓ (ramPointer=4736 after
  synth-CS guard `156f7b5a`).
- **NeoPixel RMT** ✓ (ring+matrix latched via capture + DIN replay).
- **Allocator fix**: `bridge_i2s_take` cumulative bank copy replaced
  with consume-offset cursor (`9122a04e`/`953f183e`); per-take copy
  O(new samples), bank trim re-enabled. Watchdog v5 (`105d77f9`+
  `eda4f72a`): CDP + /proc VmRSS mid-cell polling, >1GB single-renderer
  abort — committed and active in sweep/chips/probe harnesses.
- **Variants**: S3/C3/C6 chips spec 18/19 ✓ (S3 matrix fixed by
  live-pins fallback; peaks ~660–720MB, no balloons with v4/v5 guards).

## Missing features to implement NEXT (prioritized)

From FEATURES.md ⏳ cells — implement or prove per row, no row left ⏳
without a named missing mechanism:

1. **Variant browser sweep** (S3/C3/C6/SC/CAM): per-feature cells for
   every ⏳ matrix cell — boot ✅ exists (chips spec); WiFi/BLE radio
   cells on S3/C3/C6 (gateway/virtual-controller paths), buses
   (I2C/SPI/UART/ADC already partly in chips matrix), DAC (classic/SC/CAM
   only — silicon), TWAI, USB-Serial/JTAG (S3/C3/C6 silicon-present).
2. **Bridge SPI slaves row**: spi-c full pass (CC1101 MARCSTATE after
   CS-framing rebuild), then S3/C3/C6 slave cells.
3. **SD-over-SPI + SDMMC**: SD-SPI proven classic/SC; SDMMC host cells
   for classic/S3; CAM SD ✅ exists.
4. **ESP32-C5**: no crate in tree. Clone `esp32c6` → `esp32c5` with
   delta checklist (clock tree, memory map, WiFi 2.4GHz-only radio,
   802.15.4, PSRAM, USB-Serial/JTAG, per TRM); boot-to-serial proof via
   arduino-cli (`esp32:esp32:esp32c5` boards exist in installed core).
5. **ESP32-S31**: crate + bridge routing exist (`esp32s31` board string,
   CLI `--chip s31`); proof = standalone boot (needs IDF/PIO images —
   no Arduino S31 board in installed core) then frontend board type.
6. **USB-OTG device** (S3/classic): engine models partial; classic has
   no USB module at all (proven absence, see Blockers).
7. **MCPWM, ADC continuous, Touch, LCD i80/RGB, Flash encryption**:
   engine models present upstream; browser cells pending per chip.
8. **Thread/802.15.4 (C6)**, **Ethernet (classic/SC/CAM)**: models
   present (radio154 relays / eth model); cells pending.

## Deferred testing

Component re-test is deferred until the engine is mature (user
directive): no full-catalog re-sweeps; targeted cells only, per-item
verdicts with RSS peaks. Variant subset with honest counts preferred
over rushed full sweeps.

## Exact resume steps

1. Rebuild wasm from HEAD (includes CS-framing `5fe21376`), mirror
   byte-identical ×4 + sha256 proof, repin chips spec, commit mirrors.
2. RAM-gate (free ≥3GB, log value) → run remaining cells in order:
   spi-c (CC1101 verdict), onewire-dht (see Blockers), i2s-audio
   (see Blockers), each with watchdog-v5 curves logged.
3. Strip TEMP diagnostics (listed above) in the same commits that
   close their diagnoses; flip FEATURES.md cells with spec evidence.
4. Variant sweep per Missing #1; C5 crate (#4); S31 proof (#5).
5. Full regression pass (catalog sweep + chips + cam subset +
   compile-browser ESP32 cells), then final report.

## Blockers (evidence-backed, not parked)

- **I2S TX capture (classic)**: guest blocks in first `i2s_channel_write`
  (serial stops at ENABLE:1); engine counters prove the TX path never
  arms — `txcalls=0` at the step gate with state bitmask `0x1`
  (clock on, tx_running off) across probe12 + sweep cells. OUTLINK
  write counter also 0 ⇒ the 0x30 arm never fires ⇒ driver start path
  or dispatch offset is wrong. Next: engine-side write tracing for
  I2S0 register writes (which offsets actually arrive), then fix.
  Runner side is proven healthy (tickBridge/driveEsp32I2s/take all
  entered, hasDac=true, cursor math unit-tested).
- **OneWire/DHT presence**: dispatch entry logs (`[owentry]`) never
  fire in sweep cells despite dispatch calls being in the drain and
  analyzer-confirmed edge delivery (probe9: 17 toggles); presence
  still missed (OW_NOPRESENCE, OW_TEMP:-0.06), DHT still NOHDR with
  RMT RX garbage symbols. Per-change GPIO stamps (binary `2165ce94`)
  did not change the signature ⇒ classification is not the (only)
  blocker; arrival of dispatch calls is. Next: entry log at
  `dispatchOptionalProtocols` itself + pinToNet endpoint dump for
  GPIO15; RMT RX clock derivation audit in `esp32/src/rmt.rs`.
- **spi-c clean run**: MFRC522 board previously trapped the worker
  at boot (OOB panic `b09ff55d`, fixed). Remaining spi-c failures are
  environment (HMR context-destroyed ×5 attempts post-reboot) —
  rerun in a quiet window; mechanism already proven via SD/MFRC
  register reads above.
- **USB classic**: proven absent — no `usb` module in `esp32/src`
  (module list verified); `esp-soc/usb_host` serves other chips.
  Classic USB-OTG device = engine-scope missing piece
  (`esp32/src/usb.rs` from scratch). N-A-BY-SILICON(engine scope).
- **lib-ble browser compile**: proven blocker — browser toolchain
  link fails `IRAM0 segment data does not fit` (harvested plan linker
  script vs backend config); backend path green (`esp32sc-ble.spec.js`).
