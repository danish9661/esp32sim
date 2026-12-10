# Running the emulator in the browser (WebAssembly)

The whole emulator — both Xtensa cores, the SoC, the boards, the virtual WiFi and subnet —
compiles to a single WebAssembly module and runs inside the page, in a Web Worker. Nothing is
uploaded anywhere: firmware is read from the visitor's disk (or fetched from files you host next
to the page) and executed in the tab.

## Build and try it

```sh
tools/wasm-build.sh                      # -> web/wasm/esp32sim.wasm (needs the wasm32-unknown-unknown target)
tools/fetch-demo-assets.sh               # mask ROM ELFs, xterm.js, the Linux image (--no-linux skips its 16 MB)
python3 -m http.server -d web 8790       # any static server; file:// will not do (workers, fetch)
open 'http://127.0.0.1:8790/run.html?wasm&fw=hello'
```

Every demo in `web/wasm/fw/demos.json` boots from the mask ROM, which is not committed: without the
fetch the page stops at `esp32s3_rev0_rom.elf: 404`. xterm.js is only for the Terminal tab.

`?wasm` switches `web/run.html` from its WebSocket transport to the worker; the page gains a
firmware panel: board, flash/PSRAM size, an optional WiFi spec, function stubs, and file inputs
for the mask-ROM ELF, `bootloader.bin`, `partition-table.bin`, the app image, its ELF (symbols
— needed for stubs) and a script. The ROM input may stay empty: the page then fetches
`wasm/fw/<chip>_rom.elf` for the chip the board implies, and refuses to boot without one (a ROM boot
from empty memory would run silently). Picking a board sets the flash and PSRAM sizes the demos use.
**Boot** starts it, and pressing it again replaces the machine without reloading the page, so the
chosen files stay; the rest of the page — console tabs,
display, touch, buttons, knob, audio, camera — is the same UI the native emulator serves.

For your own demos, `?wasm&fw=<name>` loads `web/wasm/fw/<name>.json` and boots it without
clicking (format in `web/wasm/fw/README.md`). Everything in that directory except the manifests
and `public/` (our own demo firmware) is git-ignored: the mask ROM is Espressif's and other firmware
is whoever built it; host them only where you may.

## On GitHub Pages

`.github/workflows/pages.yml` builds the module on every push to `main`, runs
`tools/fetch-demo-assets.sh` (the mask-ROM ELFs from the Apache-2.0 `espressif/esp-rom-elfs` release,
xterm.js, the Linux image), and publishes `web/` — so the page at
**https://mikroverk.github.io/esp32sim/** is the emulator, with the demos in
`web/wasm/fw/demos.json` — hello_world, the Touch-LCD-4B energy panel with its SID player, the Atech
Pocket Synth, and the C3 and C6 demos — one click away and the file inputs for anyone's own firmware. It
also runs `tools/fetch-pocket-tank.sh` for the **pocket-tank** demo ([mediacutlet/pocket-tank](https://github.com/mediacutlet/pocket-tank),
MIT): it checks the committed bootloader, partition table and app in `web/wasm/fw/public/` (the bytes of
the project's browser installer, whose host answers GitHub's runners with something else) and fetches the
7.56 MB model from the repository, all pinned by SHA-256. The workflow also fetches the **Linux-on-esp32-S3** flash image
(GPL-3.0, [svermigo/Linux-on-esp32-S3](https://github.com/svermigo/Linux-on-esp32-S3), release 0.7,
pinned by commit and SHA-256 in `pages.yml`) so the `linux` demos boot it — `linux-term` opens on the
xterm.js terminal tab (manifest `terminal: true`), where `vi`, `top` and colours render properly; the image is never
committed here — the source for everything in it is that repository. On a `github.io` host the page starts in wasm mode without
`?wasm`. Firmware committed under `web/wasm/fw/public/` is ours, except pocket-tank's three MIT parts next to its license; the panel is a
separate build with placeholder `secrets.h` values (checked with `strings` against the real ones).

**Demo data without a rebuild.** The panel firmware has a `demo` data partition (0x610000,
64 KB); when it holds a JSON document the firmware renders that — prices for today and
tomorrow, hourly kWh, tile states, header power, a fixed clock — and never starts WiFi. The
manifest writes `public/energydata.json` there (`flash_at`), so changing the demo is editing a
JSON file; real boards have the partition erased and behave as before. Natively:
`--flash-at 0x610000=web/wasm/fw/public/energydata.json`.

## What it is

`tools/wasm-test.mjs` runs the built module under Node through the same manifests the page
uses and fails on a panic or a missing console line; CI runs it after the goldens.

Every chip is in the one module: `esp32sim_new` takes a board name, and `esp32c3` or `esp32c6`
builds the RISC-V machine instead of the Xtensa one; `esp32` or a classic board name such as
`ttgo-tdisplay` builds the classic ESP32; `esp32s31` (a bare module) or `mosaico` builds the
ESP32-S31, the Mosaico with its flash, PSRAM and eFuse as the CLI's `--board mosaico` sets them.
`esp32sim_set_imu_motion(emu, mode)` before the first instruction selects a board's scripted IMU
motion (`waveshare-amoled18-v2`, `mosaico`), as `--imu-motion` does; a manifest asks for it with
`imu_motion`. The C3 has no `WebServer` of its own — it is
console-only — so the wasm layer turns its console into the same `{"t":"serial"}` messages the
S3 sends, and `esp32sim_cpu_hz` tells the worker which clock to pace against (240 MHz vs 160).

```
web/run.html     the UI, unchanged; `link` is either a WebSocket or the worker
web/emu.js       page side: firmware panel, manifest loading, window.EmuLink
web/wasm/worker.js   owns the wasm instance, paces it to wall time, relays the UI protocol
wasm/            the crate: a C ABI over the S3, C3 and C6 machines (esp32sim_new / load / wifi / stub /
                 boot / run / out_* / in_*); no bindgen, no dependencies
```

Inside the module the machine talks to the page through the same `WebServer` the native build
uses, in **queue mode**: every `send_text`/`send_binary` lands in an outbox the worker drains
after each run slice (`docs/web-ui.md` is the protocol on both sides). The worker keeps the
machine at wall time: it computes the cycle count the clock has earned, runs in ≤2 M-cycle
slices, yields every 25 ms so frames and audio flow, and resynchronises instead of bursting if
the tab falls half a second behind. `Date.now()` is passed in for the emulated SNTP server.

## What works, measured (M-series Mac, Chrome)

| firmware | in the tab | notes |
| --- | --- | --- |
| IDF hello_world | real time | ROM → bootloader → app, `esp_restart` reboots through the ROM |
| **Linux 6.11 on the ESP32-S3** (svermigo/Linux-on-esp32-S3) | real time, ~4× under Node | the esp-hosted network adapter on core 0, Linux XIP from flash on core 1, cramfs root, jffs2 overlays; login and a shell typed on the page console (UART0). Needs the `wifi` spec (PHY calibration) and a stub on `nimble_port_init` — no Bluetooth baseband is modelled, so BLE provisioning is skipped |
| Waveshare Touch-LCD-4B energy panel + SID player | **real time**, ~62 Minsn/s | LVGL at 60 fps, touch, the tune plays through WebAudio |
| Atech 14-port synth | real time | ST7735 and WS2812 decoded, buttons/knob, scripted scenario |
| ESP32-C3 hello_world | real time | one RV32IMC core, console only — pick board `esp32c3` |
| ESP32-C6 hello_world | real time | one RV32IMAC core, console only — pick board `esp32c6` |
| LilyGO TTGO T-Display spot prices (MicroPython) | real time, ~3× under Node | the classic ESP32: stock MicroPython v1.29.0 booted by the ROM from the combined image, the app from a LittleFS image in the vfs partition, the ST7789 135×240 over VSPI; demo data, no Wi-Fi — board `ttgo-tdisplay` |
| ESP32-C6 802.15.4 energy scanner | real time | the Waveshare ESP32-C6-LCD-1.47: LVGL spectrum on the ST7789 over SPI2+GDMA, WS2812, energy detect from the MAC model's moving 2.4 GHz picture; BOOT on the page — board `waveshare-c6-lcd147` |
| ESP32-P4 Scintilla synth (`p4-lcd35-synth`) | about a quarter of real time (one uncontrolled measurement: Chrome on an M-series Mac, 180–190 Minsn/s counted, 24–26 %) | the Waveshare ESP32-P4-WIFI6-Touch-LCD-3.5: LVGL on the ST7796 over SPI2 and the AXI-GDMA, FT5x06 touch, the ES8311's audio from I2S1; no C6, so BLE MIDI is off — board `waveshare-p4-lcd35` |
| ESP32-S31 ESP-Mosaico compass (`s31-mosaico`) | about four fifths of real time (one uncontrolled measurement, 2026-11-15: headless Chrome 157 on an M-series Mac, two runs: 460–540 Minsn/s counted, 71–91 % once the UI is up; under Node 0.88×) | Espressif's ESP-Mosaico: `examples/mosaico-demo` through esp-mosaico-bsp, LVGL 9 on the round CO5300 480×480 over GP-SPI2 in QSPI mode with the BSP's TE-synchronised full frames, CST9220 touch, the AI button and the Boot key, the motor through LEDC, the BMI270 and both BMM150 turned by the board's scripted handling (`imu_motion` in the manifest) — board `mosaico` |
| ESP32-C6 Contiki-NG | real time | Contiki-NG as an unmodified IDF app: its own scheduler and 802.15.4 stack over the emulated MAC |
| …two of them on one medium | real time | a manifest with a `nodes` array boots a network through `esp32sim_net_*` instead of `esp32sim_new`: several motes, one medium, no simulator behind them |
| …an RPL/IPv6 network | real time | rpl-udp server (the DAG root) and client: the client joins, then UDP request and reply every 10 s over 6LoWPAN, RPL Lite, CSMA and hardware ACKs |

The browser's Xtensa block scheduler can compile hot integer/branch/memory blocks into
additional WASM modules. After 32 executions, an eligible block is installed in the emulator's
exported function table. Subsequent calls stay inside WASM; JavaScript compiles and retires
modules but does not dispatch each block. Calls have generated WASM paths; window overflow
and illegal calls retain the existing exception handling. A supported prefix ending in a
return can also be compiled: the return uses the existing interpreter helper, preserving
its window and exception semantics. Other unsupported operations keep their block interpreted.
Unaligned, unmapped, read-only and peripheral accesses use the ordinary bus helper.

Compiled WASM blocks can survive decoded-arena turnover. Reuse requires matching every decoded
instruction, the block length and the fast-memory contract. At each arena flush, retention is
limited to the two most recent decoder generations, 16,384 blocks and 64 MiB of emitted WASM
per core. New code can grow beyond those retention limits between flushes; engine-generated
machine code and other browser allocations are additional. The host reports peak live emitted
bytes and module counts to make this tradeoff measurable.

Whole-block calls use a separate path when entry checks prove there can be no register-window
collision and no active loop end within the block. That path omits per-instruction entry,
budget, overflow and loop-end tests. Generated code loads only the block's operand registers
and computes register-window collision state once per entry. Budget cuts, resumptions and
states that fail either guard keep their checked path.

Once a block is hot, the emitter also tries to form a *region*: the block plus the blocks
reachable from it over statically known edges (fallthrough, conditional-branch target, `J`,
and the backedge of a hardware loop set up inside the region), compiled as one function.
Formation starts with at most 8 chunks, 64 instructions and 4 code pages; splitting at
hardware-loop ends can add chunk boundaries without adding instructions. Guest registers stay in WASM locals
across the internal edges; continuing inside the region checks the remaining instruction
allowance and whether a helper or code-page store requires an exit. Anything that
could make a block boundary observable leaves the region instead: interpreter helpers and
stores into one of the region's own code pages make the next chunk head exit, calls, returns
and computed jumps end a chunk, and entry checks cover page versions, probe boundaries, an active hardware loop,
and window and coprocessor state. A region's continuation
exits carry the next PC and are never mid-block cuts, so budget cuts inside a chunk still go
through the chunk's own block module. A dispatch at any chunk head of a live region enters the
region at that chunk, and a head already inside a live region does not get a region of its
own. `ENTRY` may head a region; the window proof is redone after the rotation. The profile
build (`jit-profile`) reports regions formed, entries, generated-entry rejects and instructions retired
per core.

The PIE (coprocessor 3) instructions the TinyDraw tile kernels use are emitted on WASM SIMD:
aligned 128-bit load and store with post-increment, lane compares, the bitwise q-register
operations, 32-bit lane insert and zeroing. So is the dot product of on-device inference
(pocket-tank's 4-bit matmul): signed 8- and 16-bit multiply-accumulate into ACCX, with and
without its load, the ACCX reset, and the RUR of ACCX_0/ACCX_1 that follows each dot product.
The products are widening vector multiplies with 64-bit lane sums, and ACCX is updated with
the interpreter's 40-bit saturation. Q registers stay in CPU memory as `v128` values; generated
functions have one `v128` and one `i64` scratch local. The CP3-disabled check is proved once per
body next to the FP one. Other PIE instructions keep the interpreter, and a block containing
any of them stays interpreted.

Compiled execution uses the same instruction-count timing as the default block interpreter.
Timer budgets, interrupts, loop ends, code-page versions and observer boundaries still bound
execution. This does **not** extend the receipt-based cycle model or establish cycle accuracy.
The earlier `esp32sim_jit_prepare/commit` experiment remains available for its synthetic test;
the page no longer uses it to run firmware.

Custom WASM hosts must provide `host_jit_compile` and `host_jit_release` from
`web/wasm/jit.mjs`, alongside `host_log`. The module exports `__indirect_function_table`.
Append `&jit=0` to the page URL, or configure `esp32sim_set_jit(emu, 0)` before
running, to compare with the interpreter;
`esp32sim_block_jit_insns(emu)` counts retired instructions through compiled blocks, including
memory helpers, on the S3 and the classic ESP32 (0 on the RISC-V chips, whose blocks keep no count). `createJitHost` exposes compilation, failure, release and compile-time counters.

`esp32sim_jit_stats(emu, out, out_len)` writes the machine-aggregated JIT/block counters
(all cores; both chips of a P4+C6 pair) as u64 fields in this append-only order, returning
the number written (`min(out_len, 13)`; a null buffer or zero length writes nothing and
returns 0, a null emulator zero-fills a valid buffer and returns 0):
0 `jit_enabled` (JIT requested on any core), 1 `blocks_built`, 2 `block_flushes`,
3 `blocks_compiled` (regions compiled on RISC-V), 4 `resident_blocks` (entries holding
compiled code, Xtensa only), 5 `translated_instructions` (sum of block lengths at each
successful per-block compilation, Xtensa only; region copies are not recounted),
6 `jit_retired_instructions` (the `esp32sim_block_jit_insns` count),
7 `interpreted_instructions` (`insn_count - jit_retired_instructions` on Xtensa, the
whole `insn_count` on RISC-V, which keeps no retired-through-JIT count),
8 `fallbacks` (defined as field 7: instructions retired without compiled code, including
fused-loop iterations), 9 `cache_hits` (interior-alias hits, Xtensa only),
10 `code_bytes`, 11 `fused_loop_fires` (fused counter-loop dispatches, Xtensa only),
12 `insn_count`. `esp32sim_jit_stat(emu, field)` reads one field as f64 (NaN for a null
emulator or an out-of-range field). Both exports are always present and additive; the
worker does not forward them (direct ABI only).
`ESP32SIM_NO_WASM_JIT=1 node tools/wasm-test.mjs ...` exercises the interpreter on the same build.

`tools/wasm-jit-test.sh` builds a separate test-enabled module and runs generated-code
comparisons with the interpreter under Node, including budget/resume, timers, register windows,
loops, memory faults and code invalidation. CI runs it alongside the firmware smoke tests.
It does not overwrite `web/wasm/esp32sim.wasm`.

An optional `jit-profile` feature adds statistical block profiling to the WASM build. Its
host must supply `env.host_profile_now`, a monotonic millisecond clock (for example,
`() => performance.now()`). Call `esp32sim_profile_report(emu)` to emit per-core TSV through
`host_log`: sampled PCs, compiled/interpreted status, instruction counts, elapsed samples,
unsupported operations and block operations. Blocks are sampled with probability 1/4096
using a pseudorandom sequence. PC rows describe the first sampled decoded shape; profiles
of self-modifying code may combine multiple shapes at the same PC. Counts include trap
iterations and compiled helper execution, so they are estimates rather than exact opcode
retirement counts. Elapsed samples include lookup and dispatch but exclude the outer SoC
scheduler. Clock-call overhead and quantization can dominate these short intervals; do not
convert their sum into a wall-time breakdown. Use uninstrumented runs to measure speed.
Normal builds contain neither the sampling code nor the clock import.

## Limits

- **No NAT.** The browser has no sockets. With a `wifi=` spec the firmware still associates,
  gets a DHCP lease, resolves names and syncs time against the emulated subnet, but connections
  past the gateway are refused (the `--net none` behaviour). The [host Ethernet relay](#host-ethernet-relay)
  below lets a page carry the guest's frames to a host helper instead.
- **No file outputs**: `--wav`, `--tft-png`, register traces — the page is the output.
- **Emulator log lines** (`[emu] …`) that the native build prints to stderr do not exist here,
  except the ones the wasm glue forwards (stubs, resets, load errors) to the console tab and the
  browser console.
- **Memory**: flash + PSRAM + SRAM + ROM plus the block caches; the panel configuration takes
  ~45 MB of wasm memory. The block tables are sized smaller than natively (`block.rs`).
- Audio needs one click on **enable audio** — browsers will not start WebAudio otherwise.

## A network of motes

A manifest with a `nodes` array boots a *network* rather than a single machine: the page calls
`esp32sim_net_new` and, per node, `esp32sim_net_add` (its MAC, board, position and power-on
offset) and `esp32sim_net_load`, then `esp32sim_net_run` advances the whole network to a point in
network time while `esp32sim_net_console_take` and `esp32sim_net_stat` report what each mote did.

```json
"nodes": [ { "mac": "02:00:00:00:00:01", "start_ms": 0,    "x": 0, "y": 0 },
           { "mac": "02:00:00:00:00:02", "start_ms": 1300, "x": 2, "y": 0 } ]
```

The medium and the lock-step are in the module (`esp32c6::net`), not in the worker, for the same
reason the Cooja front end keeps them in Rust: `Machine::run_until_cycle` stops at the instruction
that starts a transmission and `SocBus::radio_receive` puts a frame on the air at its first
preamble byte, so the exactness is already there and a native test can hold it to it
(`esp32c6/tests/net.rs`). The worker only paces network time to the wall clock and relays.

A node may carry its own `files` and `symbols`: an entry of a kind the node names replaces the
shared one, so a root and a client — two images — share one
bootloader and partition table and differ only in `app`.

`start_ms` is not cosmetic. Two identical images booted at the same instant are deterministic to
the cycle, so their application timers never drift apart: every broadcast is sent while the other
mote is transmitting, and nothing is ever heard. Real motes are staggered by their power-on; here
it has to be said out loud.

The browser build script defaults to LLVM inline threshold 4000, selected by
[EX154](experiments.md#ex154) on Rust 1.98.1. Set `RUSTFLAGS` explicitly to override
it; `RUSTFLAGS='' tools/wasm-build.sh` uses the compiler's default threshold.
The script leaves the Rust-produced WASM unchanged unless `WASM_OPT=1` is set,
which requests Binaryen `wasm-opt -O3` and requires that tool to be installed.
The measured configuration used no Binaryen postprocessing. `CARGO_ENCODED_RUSTFLAGS`,
when set, takes precedence over `RUSTFLAGS` under Cargo's usual rules.

## Access points and the Network panel

`esp32sim_wifi(e, ptr, len)` takes the CLI's `--wifi` spec (`ssid=`, `psk=`, `chan=`, `bssid=`,
`epoch=`); each further line is another joinable access point on the same network, as a
repeated `--wifi` (at most 8, the first line's `epoch` only; a later one without a `bssid` gets
one derived from its SSID). A list the CLI would refuse is refused whole, with the reason on
`host_log`. A manifest's `wifi` is one spec or a list of them; the Configure dialog's WiFi field
separates them with `;`.

`esp32sim_netmon(e)` gives the page the Network panel (`web/netmon.js`) that a `--web` run with
`--wifi` has: one `{"t":"netmon","linktype":1}` message, then every Ethernet frame the station
sends and receives as a binary message of type 5 (`[5][dir: 0 from the station, 1 to it][emulated
µs, u64 le][frame]`, the `--pcap` frames, live). On the P4 the station is its co-processor C6.
0, or 1 for a chip without WiFi; a second call changes nothing. The worker calls it whenever a
WiFi spec is set, as `--web` does. A manifest's `netmon_open: true` opens the panel at once and
`min_net_frames` makes `tools/wasm-test.mjs` require that many frames; `console` (`usb`, `uart0`,
`term`) names the tab the firmware prints on. `c6-wifi.json` shows all of it: the committed
station of `examples/c6-wifi-station` with two access points and three networks around them
(`wifi_nearby`, below).

## Networks around the station

`esp32sim_wifi_nearby(e, ptr, len)` sets the networks around the station, the CLI's
`--wifi-nearby`, replacing the ones there were: UTF-8 text with one of the option's specs per
line (`ssid=`, `chan=`, `rssi=`, `secure=`, `bssid=`; blank lines are skipped, no lines means
none), at most 32. A scan lists them with their channel, signal and security, and joining one
fails as out of reach ([EX237](evidence/wifi-nearby/README.md)). A manifest lists them as
`wifi_nearby`, one spec each. Call it after `esp32sim_wifi`,
before or after boot; a new `esp32sim_wifi` starts with none around. The P4 with its C6 gives
them to the C6's access point. A network with the access point's own SSID or BSSID is left out,
as the option leaves it out, and `host_log` says why. 0, or 1 without the access point or for
text the option would refuse (an unknown key, two networks on one BSSID, more than 32), with the
reason on `host_log` and the networks unchanged ([EX267](evidence/wifi-nearby-wasm/README.md)).

## WPA3 and Wi-Fi Enterprise

The `--wifi` spec's `mode=` (and therefore `esp32sim_wifi`'s) selects how a station proves
itself; with no `mode=` a passphrase is WPA2-PSK and no passphrase is open, as before:

| `mode=` | AKMs advertised | PMK from | 4-way handshake |
|---|---|---|---|
| `wpa2-psk` (default with `psk=`) | PSK (2) | PBKDF2 passphrase | SHA-1 PRF, HMAC-SHA1 MIC, descriptor v2 |
| `wpa3-psk` | SAE (8) | SAE exchange | SHA-256 PRF, AES-CMAC MIC, descriptor v0 |
| `wpa2-wpa3-psk` (`mixed`) | PSK (2), SAE (8) | SAE if the station completed it, else the passphrase | by the negotiated AKM |
| `wpa2-ent` | 802.1X (1) | the host (below) | SHA-1 PRF, HMAC-SHA1 MIC, descriptor v2 |
| `wpa3-ent` | 802.1X-SHA256 (5) | the host (below) | SHA-256 PRF, AES-CMAC MIC, descriptor v3 |

WPA3-Personal (`wpa3-psk`, `wpa2-wpa3-psk`) is answered by the emulator itself: SAE commit
and confirm over group 19 (P-256), Hash-to-Element when the station asks for it (auth status
126, which ESP-IDF's `WPA3_SAE_PWE_BOTH`/`HASH_TO_ELEMENT` do because the beacon's RSNX
element advertises SAE H2E capability) and hunting-and-pecking otherwise, then the 4-way
handshake above and DHCP. Group 20 (P-384) is answered for hunting-and-pecking only (ESP-IDF
offers group 19 only, and its H2E form needs SHA-384 HKDF plus a P-384 SSWU Z, which IDF's
`sae.c` does not implement either). An optional `sae_id=` names the H2E password identifier
the access point expects. FFC groups, SAE-PK, OWE and FT are not answered (a commit for them
is refused, status 77/1). SAE commit randomness is derived deterministically from the
passphrase, SSID and both MACs, as the emulator's WPA2 nonces are — right for a test access
point, not a production one. Protected management frames are negotiated (and an IGTK is
delivered in message 3) but, as with CCMP data here, management frames themselves are not
actually protected: the air carries them in the clear behind the same plaintext framing the
WPA2 path uses.

Enterprise modes (`wpa2-ent`, `wpa3-ent`) do no EAP themselves: the access point asks for
the station's identity after association, then passes every EAP packet between the station
and the host untouched, and starts the 4-way handshake only when the host delivers the PMK.
The engine never sees a RADIUS server address or shared secret; a host outside the emulator
(the gateway) speaks RADIUS to a real server and moves EAP packets and keys across this
contract, mirroring the Ethernet relay's shape:

| export | effect |
|---|---|
| `esp32sim_wifi_radius(e, ptr, len)` | spec ``/`enable=1`/`1` enables, `enable=0`/`0` disables; 0, or 1 with the reason on `host_log` |
| `esp32sim_wifi_radius_take(e)` | drain EAP packets from the station; returns the count |
| `esp32sim_wifi_radius_ptr(e, index)` / `_len(e, index)` | one drained packet's bytes/length; valid until the next take |
| `esp32sim_wifi_radius_receive(e, ptr, len)` | hand one complete EAP packet (4–2048 bytes) from the host to the station; 0, or 1 |
| `esp32sim_wifi_radius_pmk(e, ptr, len)` | deliver the PMK (32 bytes) or MSK (64 bytes, first 32 used); starts the handshake; 0, or 1 |

Each packet is one complete EAP packet (code, identifier, length, type), oldest first, no
802.1X or 802.11 framing. The expected gateway sequence per authentication: enable the relay
(after `esp32sim_wifi` with an enterprise mode, before or after boot); forward each taken
packet into an Access-Request (echoing `State`); forward each answer's EAP packet back with
`_receive`; on Access-Accept, deliver the MSK from the MPPE-Send-Key/Recv-Key attributes
with `_pmk` (after handing the station the EAP-Success if the answer carried one — if it
did not, the authenticator sends a Success itself, with the next identifier, before message
1). One station at a time, as everywhere here. The worker carries the same contract:
`{op:'wifi-radius', id, spec}` → `{wifiRadiusDone:id, ok}`, packets arrive as
`{radiusEap: ArrayBuffer}` messages, `{op:'wifi-radius-rx', id, data}` →
`{wifiRadiusRxDone:id, ok, rc}`, `{op:'wifi-radius-pmk', id, data}` →
`{wifiRadiusPmkDone:id, ok, rc}`. On the CLI the same queue is driven by the built-in
RADIUS client instead: `--wifi-radius HOST:PORT,secret=SECRET` with an enterprise `--wifi`.

## Host Ethernet relay

S3, C3 and C6 provide an optional Ethernet transport behind their virtual AP.
Configure the AP with `esp32sim_wifi`, then call `esp32sim_ethernet_relay(e, 1)`
before boot. Association and WPA2 still run in the emulator; the host supplies
the network behind the AP, including DHCP. This mode bypasses the built-in
`VirtualNet`. With relay disabled, the existing virtual subnet remains the default.
Native Rust hosts use `SocBus::set_ethernet_relay`, `take_ethernet_frames` and
`receive_ethernet_frame` for the same operations.

| Export | Contract |
| --- | --- |
| `esp32sim_ethernet_relay(e, enabled)` | Nonzero selects relay, zero restores the built-in network; returns 0 on success, 1 on error. |
| `esp32sim_ethernet_take(e)` | Drain TX in FIFO order; returns the number of frames in the new batch. |
| `esp32sim_ethernet_ptr(e, index)` | Pointer to a drained frame; null for an invalid index. |
| `esp32sim_ethernet_len(e, index)` | Frame length; zero for an invalid index. |
| `esp32sim_ethernet_receive(e, ptr, len)` | Copy an inbound frame; returns 0 if queued, 1 if rejected. Requires an AP and relay mode. |

Frames contain Ethernet headers and payloads without FCS, from 14 through 1518
bytes. Each direction holds at most 64 queued frames in relay mode. Excess TX
frames are dropped and counted in the WiFi link's `tx_dropped` (`StationLink`); a full RX queue rejects injection. Delivery can drop frames
when the guest has no free receive descriptor. Drain after each run slice and
copy bytes before the next `ethernet_take`, which replaces the entire batch.
Recreate JavaScript memory views after calls that may grow WASM memory.

Changing modes clears pending Ethernet queues; selecting the same mode leaves
them intact. Configure transport before starting guest connections. Switching
modes does not migrate DHCP leases or TCP connections. Chip reset clears pending
frames but preserves the AP, network object and relay selection. A drained WASM
batch remains readable until the next `ethernet_take` or emulator deletion.

The [Arduino relay check](evidence/ethernet-c3-2026-10-02/relay.mjs) shows the ABI
with a host DHCP responder.

## IPv6 over Wi-Fi

IPv6 (EtherType `0x86DD`) follows the same two modes as IPv4, and the two never
answer the same frame: relay mode belongs to the host gateway, the built-in
network answers its own when the relay is off. Whichever mode is on, a guest
can be given an IPv6 address, and that address comes from Router
Advertisement + SLAAC with the prefix `fd00::/64` — no DHCPv6 anywhere (both
the gateway and the built-in network send RAs with the M and O flags clear, so
SLAAC plus IPv4 DHCP carry the guest's configuration).

**Host Ethernet relay (gateway-owned).** With `esp32sim_ethernet_relay(e, 1)`
on, `0x86DD` frames pass through untouched in both directions, under exactly
the [relay contract above](#host-ethernet-relay): Ethernet without FCS,
14–1518 bytes, at most 64 queued each way, drained and copied per run slice.
The emulator mangles nothing — no address rewriting, no checksum touching —
so the gateway is the IPv6 router and must answer Router Solicitations,
Neighbor Solicitations and echo itself, and own any egress (NAT64/DNS64 and
the rest live there, not in the emulator). For ESP32 guests the unified
gateway serves its ESP32 realm: gateway MAC `5a:94:ef:e4:0c:dd`, link-local
`fe80::5894:efff:fee4:cdd`, ULA `fd00::1`, prefix `fd00::/64`, **unicast**
RAs in reply to a solicitation (multicast RAs never surface past the ESP32
driver/LWIP multicast filter), finite lifetimes (valid 86400 s, preferred
14400 s, router lifetime 1800 s), MTU 1500, plus an echo service and a UDP
echo service on port 5683 at its addresses. Its Pico realm (`fe80::1`,
`fd00:4::1`, `fd00:4::/64` with RDNSS, NAT64 `64:ff9b::/96`) is a separate
service on the same wire for other guests; the emulator does not join the
two up or translate between them. The same pass-through carries `0x86DD`
for a guest's own access point over the virtual station below: in relay
mode the page/gateway stack is the IPv6 client (it solicits as the station's
MAC), exactly as it is the DHCP client, and the station gives up its own
IPv6 state when the relay switches on.

**Built-in network (engine-answered).** With the relay off, `VirtualNet`
behind the virtual access point answers on the local link only: a Router
Solicitation gets a unicast Router Advertisement from the gateway link-local
formed from its MAC (`02:53:49:4d:00:02` → `fe80::53:49ff:fe4d:2`) carrying
`fd00::/64` (L+A, valid 86400 s, preferred 14400 s), router lifetime 1800 s
and MTU 1500 — the gateway ESP32 realm's values, with this network's own MAC
— or a multicast advertisement to `ff02::1` when the solicitation came from
`::`. (No periodic advertisements are sent: a guest that never solicits is
never sent one, so existing IPv4 runs are byte-identical.) Neighbor
Solicitations for the gateway's link-local or `fd00::1` get a Neighbor
Advertisement; ICMPv6 echo to either address is answered; UDP to port 5683
on either is echoed with its ports swapped, as the gateway's service does;
a TCP SYN gets an immediate RST|ACK. AAAA queries over IPv4 DNS are still
answered empty, as before, and there is no IPv6 egress: the NAT transport
is IPv4 sockets only, so off-link IPv6 (NAT64 destinations included) is
refused or ignored rather than relayed — use relay mode for egress. The
virtual station, when it is the host on the guest's own access point (no
relay), takes the client half: an RA with an autonomous `/64` configures
its SLAAC address, and it answers Neighbor Solicitations and echo for its
link-local and SLAAC addresses. It sends no solicitation of its own (an
lwIP SoftAP advertises nothing to answer it).

Limits, both modes: no extension headers are walked (a packet whose
next-header is not ICMPv6, UDP or TCP is ignored), no DHCPv6 server or
client exists, and the built-in network's answers cover its own addresses
only — traffic for other link addresses is dropped, not bridged.

## Reaching the firmware's own access point

A firmware that is itself the access point (SoftAP captive portal, provisioning) has no station
of its own for `esp32sim_wifi`'s network to serve, and the built-in access point is a different
network beside it. `esp32sim_wifi_sta(e, ptr, len)` puts the emulator's virtual station on the
air to join the *guest's* access point — the WASM equivalent of the CLI's `--wifi-sta` — and,
with the host Ethernet relay on, the page is that station's host: frames the guest access point
sends the station come out of `esp32sim_ethernet_take`, and frames the page injects with
`esp32sim_ethernet_receive` go to the guest access point once the station has joined it. A
browser or host gateway can then serve itself a captive portal (DHCP, then HTTP to the guest's
server) over exactly the [host Ethernet relay](#host-ethernet-relay) contract above; no
firmware change is needed, because association, WPA2 and the guest's own DHCP/TCP all run in
the emulator as they would on silicon.

The spec is the CLI's `--wifi-sta` text, parsed by the shared `StaConfig::parse`:
`ssid=NAME[,psk=PASSPHRASE][,mac=xx:xx:xx:xx:xx:xx]` (`password`/`pass` alias `psk`, a
passphrase is 8–63 ASCII characters, the MAC defaults to `02:53:54:41:00:01`). An open access
point is named with no `psk=`, or with an empty one (`psk=`). The worker takes
`{ op: 'wifi-sta', id, spec }` and answers `{ wifiStaDone: id, ok }`, in the `ble` style, with
the reason on `log`. The ABI returns 0 on success, 1 for a chip with no virtual station (the
P4 alone; with its C6 co-processor the station is the C6's, as its access point is), and 2 for
a null emulator, a null/overlong (>1024 bytes) or non-UTF-8 spec, or a spec the parser refuses
(no/short/overlong SSID, a short passphrase, an unknown key); a bad spec is 2 even on a chip
that would refuse a good one.

The host-side sequence, on a chip with the Ethernet relay (S3, C3, C6; the classic ESP32's bus
implements the same `SocBus` relay):

```js
const staRc = withText('ssid=portal,psk=portal-pass', (p, n) => wasm.esp32sim_wifi_sta(emu, p, n)); // 0
wasm.esp32sim_ethernet_relay(emu, 1);   // either order; both end with the station relayed, not a host
wasm.esp32sim_boot(emu, appDirect);     // before boot is the usual place; loads may precede either call
// after every esp32sim_run slice, until the guest stops (copy each frame before the next take):
for (let i = 0, n = wasm.esp32sim_ethernet_take(emu); i < n; i++) {
  const frame = copy(wasm.esp32sim_ethernet_ptr(emu, i), wasm.esp32sim_ethernet_len(emu, i));
  handleGuestFrame(frame);              // DHCP OFFER/ACK, ARP, HTTP replies, ...
}
const rc = withBytes(frame, (p, n) => wasm.esp32sim_ethernet_receive(emu, p, n)); // 1 until joined, then 0
```

Three contract points are the gateway's, not the emulator's:

- **Do not put up the built-in access point for this path.** With `esp32sim_wifi`'s access
  points beside the station (AP+STA), the station stays a host in its own right — it takes its
  own DHCP lease from the guest — and the Ethernet relay belongs to the built-in access points,
  whose network the guest's *station* uses; host frames go there, not to the guest's access
  point. A later `esp32sim_wifi` also replaces the link, station included. For reaching the
  guest's access point, attach the station alone (no `esp32sim_wifi` call).
- **The gateway is the DHCP client.** In relay mode the virtual station does no DHCP or ARP of
  its own (it gives up any lease when the relay switches on) — it only carries the joined
  station's frames, source MAC its own (`mac=` in the spec). The gateway sends DHCP
  DISCOVER/REQUEST as that MAC, learns its address, the guest access point's address (its DHCP
  server, typically `192.168.4.1` for a SoftAP — take it from the OFFER/ACK options 54/3, not
  from assumption) and answers ARP for its lease, exactly as a phone joining the SoftAP would.
  Only once the station has joined (beacon, authentication, association, and WPA2 when a
  passphrase is given — empty `psk=` needs none) does `esp32sim_ethernet_receive` accept
  frames; before that it returns 1 and queues nothing, so the gateway retries its DISCOVER
  after a run slice until the emulator accepts it. There is no joined-status export; acceptance
  of the first frame is the signal. A station that leaves the access point drops queued relay
  frames (counted as `relay_lost` in the end-of-run report); re-DHCP after a rejoin.
- **Frames are Ethernet without FCS, station-MAC sourced** (14–1518 bytes, at most 64 queued
  each way, drained and copied per slice as in the relay table above). The guest access point's
  replies arrive addressed to the station MAC; TCP/UDP to the guest's server is the gateway's
  stack over those frames, over whatever transport the page has (a WebSocket to a host helper,
  say). `esp32sim_nat_relay` is the socket-level alternative for a guest *station* on the
  built-in network; it does not reach a guest access point over this path — in relay mode the
  station's NAT does not step.

Firmware end-to-end proof (a page curling its guest AP server) is the gateway's test to run
over this contract; the ABI codes, the station spec and the not-yet-joined refusal are pinned
in `wasm/tests/abi.rs`, and the shared link's relay carry is pinned in esp-soc's
`station_link_carries_the_relay_once_joined`.
Two limits are pre-existing and unchanged here: the Ethernet relay exports address the bus
directly, so on the P4+C6 the station attaches to its C6 but `esp32sim_ethernet_relay` still
refuses on the P4's bus (use a bare S3/C3/C6 for the relayed path); and the S31 attaches a
station but has no Ethernet relay transport, so only its native-host mode (the station's own
DHCP, no host frames) is reachable there.

## 802.15.4 frames (ESP32-C6 Thread/Contiki)

A bare ESP32-C6 (`esp32c6` and its boards; not the P4's co-processor) can exchange raw
IEEE 802.15.4 frames with the page, for Thread or Contiki-NG firmware: the page acts as a
virtual peer on the air, or pumps frames between two C6 emulators in one page. Frames are
PSDUs — MAC header and payload, **without FCS** (3..=125 bytes; the hardware appends and
checks the CRC) — the shape `Ieee802154::receive` takes and a TX leaves in `tx_frame`.

| Export | Contract |
| --- | --- |
| `esp32sim_radio154_receive(e, ptr, len, rssi, lqi)` | Put one PSDU on the air. `rssi` is an `i32` in dBm (clamped to i8), `lqi` a `u32` (clamped to u8). Returns 0 offered and taken; 1 no 802.15.4 radio (not a bare C6); 2 bad arguments (null emulator/pointer, length outside 3..=125); 3 offered but the radio did not take it — not listening (or not waiting for its ACK), mid-frame, or address-filtered, the drops a real medium shows. |
| `esp32sim_radio154_receive_ch(e, ptr, len, rssi, lqi, channel)` | As `receive`, on one channel (11..=26; 0 = any, the radio's current channel — what `receive` does). A frame for another channel returns 4, not delivered and no ACK generated, before the radio is offered it (4 outranks 3; 2 still outranks the channel, and 1 a non-C6 machine). |
| `esp32sim_radio154_set_pending(e, short_addr, pending)` | Record that a short-addressed peer has (`pending` nonzero) or no longer has data pending for it: the frame-pending bit of the synthesised enhanced ACK answering its version-2 frames. A guest generating its own enhanced ACK sets the bit itself and ignores this. Returns 0 recorded; 1 no 802.15.4 radio; 2 bad arguments (null emulator, `short_addr` past 0xffff). |
| `esp32sim_radio154_take(e)` | Drain the frames the guest's radio started sending since the last call, oldest first (guest TX and hardware ACKs alike); returns their count. |
| `esp32sim_radio154_ptr(e, index)` | Pointer to a drained frame; null for a bad index or a null emulator. |
| `esp32sim_radio154_len(e, index)` | Frame length; zero for a bad index. |
| `esp32sim_radio154_chan(e, index)` | The channel (11..=26) a drained frame started on, captured at its start; zero for a bad index or a null emulator. |

An injected frame starts on the air at the cycle it is injected (`started_ago = Some(0)`,
as `esp32c6::net` delivers at a transmission's first preamble byte): `RX_SFD_DONE` follows
five byte-times later and `RX_DONE` after the whole PPDU (6 bytes of PHY overhead around
the PSDU and its FCS, 32 µs per byte), so a hardware ACK is timed off the frame's true end.
The TX queue is always on — filled at each transmission's start, including hardware ACKs —
and holds at most 1024 frames; a host that never drains drops the excess. Drain after each
run slice and copy the bytes before the next take, which replaces the whole batch (the
batch stays readable until then or emulator deletion). Every drained frame carries its
channel (`radio154_chan`, captured when it started): pump it to the far side with
`receive_ch` and nodes on different channels stay deaf to each other, while the plain
`receive` (channel 0) keeps the old same-channel assumption. A version-2 guest's own
generated enhanced ACK — fetched from its buffer when it writes
`ENHACK_GENERATE_DONE_NOTIFY`, IEs and pending bit as programmed — is what leaves on the
air; the model's synthesised ACK (pending bit from `set_pending`'s table) is only the
fallback when no notify arrives before the ACK turnaround. The `net-*` network mode is
unchanged and still pumps its motes inside the module.

The worker mirrors the BLE ops: `{ op: 'radio154', id, data, rssi, lqi, ch }` injects one
frame (`rssi`/`lqi` optional, defaulting to -65 dBm / 255, the `esp32c6::net` values;
`ch` optional, 0/absent = any channel) and answers `{ radio154Done: id, ok, rc }` with
the ABI's return code; 1 and 2 also post the reason as `{ log }`, while 3 and 4 are only
in the answer (a sleeping peer, or a frame on another channel, is normal). Every frame
the guest starts sending is posted after the run slice that started it as
`{ radio154: <ArrayBuffer>, radio154Ch: <channel> }`. To pump two C6s, forward each
worker's `radio154` buffer to the other worker as a `radio154` op with `ch` set from its
`radio154Ch` (ACKs included — each side's hardware ACKs must reach the sender waiting
for them); to be a virtual Thread node instead, synthesise the peer's frames in the page
and inject them the same way. Deterministic hosts may skip the worker and call the ABI
directly around `esp32sim_run`.

## CAN frames (ESP32 TWAI)

CAN 2.0B frames with the page, for firmware using the TWAI controllers: the page acts as
a virtual CAN peer (answer OBD-II requests, inject faults), or pumps frames between two
emulators in one page (a SocketCAN gateway can sit behind the same seam). The guest side
is the register model in `esp-periph/src/twai.rs` (IDF v5.5.4 `twai_ll`/`twai_hal_v1`
semantics): both IDF drivers work unmodified, loopback/self-test and listen-only included.
Controllers per chip: classic ESP32, ESP32-C3 and ESP32-S3 have TWAI0; the ESP32-C6 has
TWAI0/TWAI1; the ESP32-P4 has TWAI0/TWAI1/TWAI2. The P4+C6 co-simulation and the ESP32-S31
have no CAN ABI yet (the S31's bases are unverified against its IDF v6.1 headers). All
mounted controllers are classic CAN: data frames carry 0..=8 bytes. CAN FD frames
(FDF/BRS, up to 64 bytes) are part of the wire shape below and are refused on a classic
controller (rc 2); they become injectable when an FD controller (C5/S31) mounts.

C ABI (all `#[no_mangle] extern "C"`, mirroring the 802.15.4 set):

| Export | Meaning |
| --- | --- |
| `esp32sim_can_receive(e, ctrl, ptr, len, id, flags)` | Put one frame on controller `ctrl`'s bus (0-based). `ptr`/`len` are the data bytes (ignored for a remote frame; `ptr` may be null only when `len` is 0 or the frame is remote); `id` is the 11-bit standard or 29-bit extended identifier per `flags`. Returns 0 offered and taken; 1 no such controller; 2 bad arguments (null emulator/pointer, `len` over 64, identifier out of range, or an FD frame / over-8-byte frame on a classic controller); 3 offered but the controller did not take it — in reset mode, filtered out by its acceptance filter, or RX FIFO full. |
| `esp32sim_can_take(e)` | Drain the frames the guest's controllers started sending since the last call (loopback/self-reception frames never appear: they are received by their own controller), oldest first per controller, controllers in order; returns their count. Replaces the previous batch. |
| `esp32sim_can_ptr(e, index)` | Pointer to a drained frame's data bytes; null for a bad index. Valid until the next `can_take` or emulator deletion. |
| `esp32sim_can_len(e, index)` | Data length of a drained frame; zero for a bad index. |
| `esp32sim_can_ctrl(e, index)` | The controller a drained frame was sent on: pump it back with the same `ctrl`. Zero for a bad index (also controller 0 — check the index against the `can_take` count first). |
| `esp32sim_can_id(e, index)` | The identifier of a drained frame; zero for a bad index. |
| `esp32sim_can_flags(e, index)` | The `flags` bitmask of a drained frame; zero for a bad index. |

`flags` bitmask (in and out): 1 = extended (29-bit) ID, 2 = remote frame (RTR; `len` is
the requested length), 4 = CAN FD frame (FDF), 8 = bit-rate switch (BRS). Unknown bits
are ignored. A frame starts on the bus at the cycle it is injected: the guest's interrupt
is raised before the call returns, so drain the TX batch and copy the bytes after each run
slice, before the next take replaces it. Transmission completes instantly in the model
(the virtual bus always ACKs), so a guest transmitting with nothing connected still
succeeds — an acknowledgement error can only be synthesised by the host dropping frames.

The worker mirrors the 802.15.4 ops: `{ op: 'can', id, ctrl, canId, flags, data }`
injects one frame (`ctrl` optional, default 0; `data` an ArrayBuffer/Uint8Array of the
payload bytes; `flags` optional — the booleans `ext`/`rtr`/`fd`/`brs` may be sent
instead) and answers `{ canDone: id, ok, rc }` with the ABI's return code; 1 and 2 also
post the reason as `{ log }`, while 3 is only in the answer (a controller in reset mode
or a filtered-out frame is normal). Every frame a controller starts sending is posted
after the run slice that started it as one message
`{ can: [{ ctrl, id, ext, rtr, fd, brs, len, data }] }` (frame objects carry the
`flags` bits as booleans; `data` is a plain byte array of length `len`), only when the
batch is non-empty. To pump two emulators, forward each worker's `can` frames to the
other worker as `can` ops with `ctrl`/`canId`/`flags` set from the frame object
(`flags = (ext?1:0)|(rtr?2:0)|(fd?4:0)|(brs?8:0)`); to bridge a real bus, translate the
same objects to/from SocketCAN in the page or gateway and inject them identically.
Deterministic hosts may skip the worker and call the ABI directly around
`esp32sim_run`; `wasm/openhw-probe/twai-two-instance-proof.mjs` pumps two C6s that way
(OBD-II request/response plus a crafted extended-ID frame). The host-bridge experiment
(`esp32sim_new_bridge`) does not carry CAN: frames enter only through this ABI.
## USB: the page as the host on the cable

On a chip with a USB-OTG device port (ESP32-S3, ESP32-P4, ESP32-S31) the page can be the USB
host on the other end of the cable: `esp32sim_usb_attach` plugs the engine's virtual host
(`esp_periph::usb_otg::UsbLink`, the same cable the CLI's `--usb-host` drives natively, MSC
and CDC included) into the guest's port, and the page drives it one request at a time —
port operations, control transfers, bulk IN/OUT — collecting each completion after the guest
has run. The guest answers as whatever firmware it runs: a TinyUSB CDC-ACM device (slave
FIFO mode on the S3, buffer DMA on the P4) enumerates and echoes bulk data through this ABI
exactly as it does under `--usb-host`:

| `esp32sim_usb_attach(e)` | Plug the virtual host into the port (unpowered). 0 attached; 1 no USB-OTG port on this chip; 2 null emulator; 3 already attached. |
| `esp32sim_usb_port_op(e, op)` | Queue one port operation: 0 VBUS on, 1 VBUS off, 2 bus reset, 3 suspend, 4 resume. 0 queued; 1 no host attached; 2 bad arguments (null emulator, op outside 0..=4); 3 the previous request is untaken. |
| `esp32sim_usb_submit_control(e, setup, data, len, mps)` | Queue a control transfer: `setup` is the 8-byte SETUP packet, `data`/`len` the OUT data stage (0 for a read; direction and `wLength` come from `setup`), `mps` the EP0 packet size (8, 16, 32 or 64). The completion's data is the IN data stage. Codes as `port_op` (3 also when busy). |
| `esp32sim_usb_submit_bulk_out(e, ep, mps, data, len)` | Queue a bulk OUT of `len` bytes (at most 1 MiB; 0 queues a zero-length packet) to endpoint number `ep` (0..=15) at packet size `mps` (1..=2048). Codes as `port_op`, plus 2 for bad ep/mps/len or a null data pointer. |
| `esp32sim_usb_submit_bulk_in(e, ep, mps, len)` | Queue a bulk IN of up to `len` bytes (at most 1 MiB) from endpoint `ep` at packet size `mps`; a short packet or `len` bytes ends it. Codes as `port_op`, plus 2 for bad ep/mps/len. |
| `esp32sim_usb_port(e)` | Port status packed as bits: 0 VBUS power, 1 connected (pull-up seen), 2 enabled (reset done), 3 suspended, 4 remote wakeup, 8..9 speed (0 none, 1 full, 2 high). `0xffffffff` when no host is attached. |
| `esp32sim_usb_take(e)` | Drain the finished request's completion (replacing the previous one) and return 1, or 0 when nothing has finished. Bus time passes only while the guest runs (`esp32sim_run`), so submit, run, then take. |
| `esp32sim_usb_outcome(e)` / `esp32sim_usb_packets(e)` / `esp32sim_usb_naks(e)` | The taken completion's outcome (0 done, 1 stall, 2 babble, 3 disconnected, 4 not running, 5 cancelled), packet count and NAK count. Valid only after `take` returned 1. |
| `esp32sim_usb_ptr(e)` / `esp32sim_usb_len(e)` | The taken completion's data (IN/control-read bytes), valid until the next `take` or emulator deletion; null/0 when nothing was taken. |

Enumeration is the page's job: VBUS on, wait for `port` bit 1, reset, then the chapter-9
sequence (`GET_DESCRIPTOR` device at `mps` 8 first, re-read at the descriptor's
`bMaxPacketSize0`, `SET_ADDRESS`, configuration and strings, `SET_CONFIGURATION`) — the
descriptor parsing and timings in `esp_soc::usb_host` (`UsbHost::enumerate`) are the native
reference for what a host sends. One request is in flight at a time: a second submit returns
3 until the first completion is taken.

The worker (both `worker.js` copies) mirrors this as `{ op: 'usb', id, action, ... }`,
answered by `{ usbDone: id, ok, rc, ... }` with the ABI's codes: `action: 'attach'`,
`'status'` (adds `port`), `'portOp'` with `op2` 0..=4, `'control'` with `setup` (8 bytes),
optional `data` and `mps`, `'bulkOut'` with `ep`, `mps`, `data`, `'bulkIn'` with `ep`, `mps`,
`len`, and `'take'`, which on success adds `outcome`, `packets`, `naks` and the completion's
`data` as a transferred ArrayBuffer, or answers `rc: 6` when nothing has finished yet (poll
it after run slices). There is no push mirror: the page drives the host loop itself.

Limits: this is the page as *host* against a guest *device*. Guest firmware in USB host mode
is not modelled (the DWC2 host side does not exist), so a page cannot be the device a guest
host talks to; interrupt/isochronous endpoints ride the bulk submit calls at request
granularity (no per-(micro)frame scheduling), and transfers cap at 1 MiB each.

### Matter over Thread: SDK audit and the OT-commissioning fallback proof

No Matter SDK exists on the reference machine, so there is no Matter guest to
run: ESP-IDF v5.5.4 (`~/esp-idf-v5.5.4`, git `73550728`) has no
`examples/matter` (its examples are bluetooth/build_system/mesh/openthread/…)
and its `components/` carry `openthread` but no `esp_matter`/`chip` component
(ESP-Matter is a separate repository — no `~/esp-matter` checkout); a
home-directory search finds no `connectedhomeip` tree, `chip-tool` is not on
PATH or in `/usr`/`~/snap`, and no network installs were attempted. (Bumble
0.0.231 *is* installed for Python, and `~/Downloads/MATTER.md` documents a
chip-tool/VHCI flow for a different emulator, but there is no Matter firmware
or controller here to pair with.) Building the IDF Matter light example is
therefore not possible on this machine; this is an SDK-availability limit,
not an emulator limit.

What is proven instead is the Thread commissioning leg such a device needs,
with OpenThread's own Commissioner/Joiner protocol (DTLS with a PSKd,
operational dataset delivered to the joiner) — honestly **not** Matter (no
PASE/CASE, TLV, or OnOff cluster): `wasm/openhw-probe/matter-ot-commission-proof.mjs`
(two WASM C6 instances, `radio154` pumping between them, IDF `ot_cli` firmware
rebuilt outside the repo with `CONFIG_OPENTHREAD_COMMISSIONER=y` and
`CONFIG_OPENTHREAD_JOINER=y`; build commands are in the script header).
Observed on md `26eb9077`: node0 forms the network as Leader, the Commissioner
petitions and goes active, node1's EUI-64 (`ot eui64`) is added with PSKd
`J01NME`, and node1 prints `Join success` — no dataset is ever injected by
the host; afterwards both guests' active datasets agree on Network Key, PAN
ID and Channel (the joiner by design extracts only those three from the
commissioning exchange, OT `joiner.cpp`). Two host-side necessities came out
of the traces: pin the leader's dataset channel to a quiet 802.15.4 channel
(15) — `dataset init new` picks randomly, and the radio's synthetic energy
scene holds the Wi-Fi-overlapping channels tens of dB above the floor, which
keeps energy CCA busy and aborts every MLE advertisement/discovery transmit
(`ChannelAccessFailure`, `Join failed [NotFound]`); and pump with 0.1 ms
slices (`MATTER_OT_SLICE_CYCLES=16000`, the script default) — at 1 ms slices
the hardware ACKs for the attach exchange arrive after the sender's 1728 µs
ACK window (host injection+delivery quantization), reproducibly rc=3.

Phase 4 (the joiner attaching with its commissioned dataset) stalled
deterministically on the base above — every attach attempt completed at MAC
layer with rc=0 (Parent Request, Parent Response, Child ID Request, then the
leader's Child ID Response as MAC-secured level-5 encrypted fragments, each
ACKed) yet the joiner stayed `detached` through 9 backoff attempts with no
MLE warning. That is fixed (`fix/ot-attach`, on `b75ae3e9`): all five phases
now pass, ping 3/3 and the UDP echo both legs included. The root cause was
the radio model's TX-security nonce address byte order. It read
`SECURITY_ADDR0/1` little-endian in order; the hardware nonce takes the two
words big-endian, ADDR1 first — the full reverse of the byte array the IDF LL
setters pack LSB-first. OT core hands the platform the extended address
already reversed (`Radio::SetExtendedAddress`, reversed again by the
multipan programming), so the driver packs on-air-order bytes, while OT's
software RX builder (`Frame::GetSrcAddr` with `kReverseByteOrder`, then
`GenerateNonce`) expects the reverse of the on-air source. The model
therefore encrypted every key-id-mode-1 frame under the reversed address and
the receiver dropped it at the MIC check (`Mac::ProcessReceiveSecurity` →
`kErrorSecurity`, and likewise the synthesised secured enhanced ACK path,
which shares the engine). Mode-0 frames (key-id mode 0, encrypted in OT
software with its own address) and unsecured frames never showed it — which
is why the fixed-dataset two-instance attach (security-off single frames)
stayed green throughout, and why the earlier suspects did not fit: offline
decryption of the captured fragments with the known Network Key verified
the MIC under the model's (wrong) nonce, the 6LoWPAN fragment headers
(size 215, tag, offset 128 in OT's uncompressed-coordinate scheme) were
consistent, and an instrumented firmware rebuild put the drop exactly in
`ProcessReceiveAesCcm` with the frame-counter/key-sequence checks passing.
Two script bugs sat behind the fix and are also corrected: the ping
interval argument is in seconds (`PingSender::ParsePingInterval` — "1000"
scheduled the second request 1000 guest-seconds out), and the ML-EID parser
now requires a full eight-group address instead of accepting a six-group
fragment of the doubled serial interleave. `thread-two-instance-proof`
still passes unchanged.

Gateway/frontend contract this implies: a real Matter-over-Thread deployment
needs a border router owning the Thread commissioning role, NAT64/DNS64 and
IPv6 routing between the host network and the Thread mesh, and mDNS
(`_matter._tcp`) discovery if a host controller is to reach the device —
the emulator side supplies the `radio154` frame relay above plus the guest;
the border-router stack and host IPv6 reachability are the gateway's. Note
the Thread mesh-local IPv6 here is the *guest OT stack's own* IPv6 over
802.15.4 and needs nothing from `esp-soc`'s `VirtualNet`; the Wi-Fi IPv6 in
`VirtualNet` (ethertype 0x86DD) landed on md in `1b4387f1`, after this
branch's base, and is a dependency only of a Wi-Fi Matter commissioning path,
not of this proof.

## NAT through the page

The other way to give the guest the real network keeps `VirtualNet` and its NAT in the emulator
and hands the page only socket operations, one level above the Ethernet relay: the page relays
connects, bytes and closes per flow (a WebSocket per flow, say), not frames, and DHCP, ARP and the
guest's TCP stay here. Configure the AP with `esp32sim_wifi`, then call `esp32sim_nat_relay(e,
flags)`, before or after boot (S3, C3, C6, the classic ESP32, and the P4's C6; the S31 takes the
call too, not tried through the page). The NAT runs over
`esp_soc::nat::QueueTransport`; after each run slice take the records and answer with events
before the next one.

| Export | Contract |
| --- | --- |
| `esp32sim_nat_relay(e, flags)` | bit 0: on (off: no NAT, as before); bit 1: the page resolves A / AAAA (`RESOLVE`), else DNS goes out as UDP to 10.0.2.3:53; bit 2: SNTP answered here from the network clock. 0, or 1 without an access point. |
| `esp32sim_nat_take(e)` | The records queued since the last take: their byte length, the bytes at `esp32sim_nat_ptr(e)`. |
| `esp32sim_nat_event(e, kind, id, arg, ptr, len)` | One event; 1 applied (or the bytes taken), 0 for a flow or lookup not waiting for it. |

Records are `u8 op, u8 flags, u16 port, u32 id, u32 len` and `len` bytes, little-endian, each
padded to a multiple of 4: 1 TCP_CONNECT (port, IPv4[4]), 2 TCP_DATA, 3 TCP_SHUTDOWN, 4 TCP_CLOSE
(flags bit 0 abort), 5 UDP_OPEN (port, IPv4[4]), 6 UDP_DATA, 7 UDP_CLOSE, 8 RESOLVE (id = query,
port = qtype, the name). Events are 1 CONNECTED (`arg` = bytes the page takes before its first
TX_CREDIT), 2 FAILED (`arg` 1 refused, 2 unreachable, 3 policy, 4 offline), 3 TCP_DATA (returns
the bytes taken; offer the rest again after the next run), 4 TCP_EOF, 5 TCP_RESET, 6 TX_CREDIT
(`arg` bytes written), 7 UDP_DATA, 8 RESOLVED (`id` = query, `arg` = TTL, n × IPv4[4]),
9 UNRESOLVED (`arg` = rcode 2 or 3). Bounds per emulator: 16 TCP flows (a 17th SYN waits for its
retransmission), 64 KiB waiting for the guest per flow, 256 KiB of untaken data, 16 datagrams per
UDP flow. A chip reset aborts the open flows (TCP_CLOSE with abort), and so does switching the
relay off or on again, or a new `esp32sim_wifi`, which also drops the relay: the next take hands
over the old queue's records, those closes last, before any new ones. Take between switches: from
the first of a replaced queue's records that would bring the waiting ones past 256 KiB, only its
closes (TCP_CLOSE, UDP_CLOSE) are kept, so a close can name a flow whose earlier records the page
never got. [EX268](evidence/nat-relay/README.md) runs an Arduino station through it with Node's
sockets in place of a page.

Camera frames use `esp32sim_in_bin` type 3: `[3, width u16le, height u16le, RGBA...]`.
The entire message must fit 8 MiB, with nonzero dimensions and exact pixel length.
The receiver copies the message before returning and applies it at the next run
boundary. Sensor SCCB settings select output format and geometry. A board without
a camera emits `{"t":"camera-error","message":"no camera on this board"}`.

### C3 full BLE observation

Call `esp32sim_ble_full(emu)` before boot (0 = enabled, 1 = wrong chip or already
booted). This runs the guest link controller without HCI substitution. After each
run slice, call `esp32sim_ble_take(emu)` until it returns zero. Each nonzero return
is the UTF-8 byte length at `esp32sim_ble_ptr(emu)`, valid until the next take or
emulator deletion. `[ble-air]` contains modeled half-microsecond time, channel,
PDU type, AdvA, decoded name/service AD fields and the raw PDU. `[ble-config]`
contains configured scan-response data, not a transmitted packet. The bounded
1024-entry queue reports lost observations as `[ble-observer] dropped=N`.
Queued observations and the dropped count survive guest reboot. Invalid enable
calls log a reason through `host_log`. Use `esp32sim_ble_scan(emu, enabled)` for active scanning,
`esp32sim_ble_command(emu, ptr, len)` for UTF-8 `connect`, `disconnect`,
`central-stop` or `read-uuid SERVICE CHARACTERISTIC`. `central-stop` silences
a connected central. These exports return 0 on
success or 1 for invalid commands/state/chip. Reads use the guest ATT server.
The central models one unencrypted 1M CSA#1 connection with a 30 ms interval,
2 s supervision timeout and ATT MTU 23. See [EX213](evidence/ble-c3-connection/README.md)
for model limits and the production-module reconnect test.

### Virtual BLE controller and its peer

The CLI's `--ble` (the VHCI controller and its virtual central, [cli.md](cli.md)) on the S3, C3,
C6 and classic ESP32. Load the images, then call `esp32sim_ble_virtual(emu, elf_ptr, elf_len)`
with the application ELF before boot: its symbols locate the guest's controller functions. It
returns 0, or 1 after boot, for a bad ELF, a chip without the controller or an ELF it cannot use;
the reason goes to `host_log`. `esp32sim_ble_virtual_command(emu, ptr, len)` gives the peer one of
the CLI script's `ble` commands (`connect`, `discover`, `read HANDLE`, `write HANDLE HEX`,
`write-cmd HANDLE HEX`, `subscribe CCC_HANDLE`, `disconnect`) at the current emulated time; 0, or 1
with the reason on `host_log`.
The controller's `[ble]` lines (`t=<s>s ...`: advertising, discovery, reads, writes,
notifications) are kept rather than printed: after each run slice call
`esp32sim_ble_virtual_take(emu)` until it returns zero. Each nonzero return is the UTF-8 byte
length at `esp32sim_ble_ptr(emu)`, valid until the next take or emulator deletion. At most 1024
lines wait; lines lost to the bound come first as `dropped=N`. A line's time is when the
controller hands it over, so it can differ by microseconds from the CLI's, which slices
differently; the lines and their order are the same ([EX264](evidence/ble-wasm-api/README.md)).

`esp32sim_ble_nearby(emu, ptr, len)` sets the devices around the station, the CLI's
`--ble-nearby`, replacing the ones there were: UTF-8 text with one of the option's specs per line
(`name=`, `adv=` / `rsp=` hex, `addr=`, `type=`, `rssi=`; blank lines are skipped, no lines means
none), at most 32. After `esp32sim_ble_virtual`, before or after boot: the guest's scans report
them from then on, a running scan at once, as the option's devices ([EX246](evidence/ble-nearby/README.md)).
0, or 1 without the virtual controller or for text the option would refuse (an unknown key, two
devices on one address, more than 32), with the reason on `host_log` and the devices unchanged
([EX266](evidence/ble-nearby-wasm/README.md)).

The page's worker (`web/wasm/worker.js`) takes `{ op: 'ble-virtual', elf }` before `start` and
`{ op: 'ble', id, command }` (answered by `{ bleDone: id, ok }`), and posts each `[ble]` line as
`{ ble }` after a run slice, and the lines a command produced at once (a `write-cmd`'s) right after
the command, before its answer. A `ble` command is refused (`ok: false`, the reason on `log`) without
a running emulator with the controller on (before `start`, after `stop` or the end of the run, after
`create` or `net-create` until the next `ble-virtual` and `start`), and while no link is up (the last
`connected …` line was followed by `disconnected`) anything but `connect` and `disconnect`: the peer
would hold such a command for the next link, ahead of that link's `connect`, which would then never
run. `web/webble/` builds a `navigator.bluetooth` on them, so an unchanged Web Bluetooth page drives
the guest as a peripheral: [web-bluetooth.md](web-bluetooth.md).
