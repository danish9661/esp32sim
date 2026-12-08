# Real Thread firmware proof on the ESP32-C6 emulator

End-to-end proof that unmodified ESP-IDF 5.5.4 OpenThread CLI firmware
(`examples/openthread/ot_cli`, target `esp32c6`) runs on esp32sim-c6: a single node
forms a Thread network and becomes Leader; two nodes on one medium attach (MLE) once
an engine-side identity bug (below) is bypassed host-side. No engine changes were made
for this proof. Firmware binaries and logs are **not** in git; they live under
`/tmp/opencode/thread-proof/`.

Proven on branch `md` @ `ce459f28` (proof work on `thread/proof`).

## Toolchain found on this machine

| Item | Value |
|---|---|
| ESP-IDF | v5.5.4 (`~/esp-idf-v5.5.4`, git `73550728`), tools in `~/.espressif-mpy` (`IDF_TOOLS_PATH=~/.espressif-mpy`; no `~/.espressif`, no `idf.py` on PATH) |
| riscv32-esp-elf-gcc | 14.2.0 (`esp-14.2.0_20260121` under `~/.espressif-mpy/tools/`) |
| Python | 3.14.7 (`~/.espressif-mpy/python_env/idf5.5_py3.14_env`) |
| esptool (in IDF env) | v4.12.0 |
| OpenThread submodule | `a12ff0d0f` (thread-reference-20250612-424-ga12ff0d0f), lib `2e2d91a` |

Note: `~/.espressif-mpy/idf-env.json` lists only the `esp32c3` target, but the
riscv32-esp-elf tools are installed and the esp32c6 build works with them.

## Build the firmware (outside the repo)

```sh
export IDF_TOOLS_PATH=$HOME/.espressif-mpy
. $HOME/esp-idf-v5.5.4/export.sh          # must be sourced in the same shell/script
mkdir -p /tmp/opencode/thread-proof/ot_cli
cp -a $HOME/esp-idf-v5.5.4/examples/openthread/ot_cli/. /tmp/opencode/thread-proof/ot_cli/
cd /tmp/opencode/thread-proof/ot_cli
idf.py set-target esp32c6 build           # uses sdkconfig.defaults only (sdkconfig.ci.cli is empty)
ls build/bootloader/bootloader.bin build/partition_table/partition-table.bin \
   build/esp_ot_cli.bin build/esp_ot_cli.elf
```

Build result (2026-12-08): **success**, first try. `esp_ot_cli.bin` 0x124de0 bytes
(sha256 `877f69a9…`), bootloader 0x57c0, app ELF sha256 `81e5326d…`.
Config: `CONFIG_OPENTHREAD_CLI=y`, `CONFIG_ESP_CONSOLE_UART_DEFAULT=y` (UART0),
`CONFIG_OPENTHREAD_NETWORK_AUTO_START` off — the CLI is driven by script.

## Single-node proof (Leader)

`run-ot-cli.sh` in this directory, or directly:

```sh
cargo build --release --bin esp32sim-c6   # in the repo
examples/thread-ot/run-ot-cli.sh /tmp/opencode/thread-proof/ot_cli/build 90 ot-leader.log
```

Equivalent emulator invocation (the script file drives UART0 at emulated times
2/8/10/12/14 s: `ot factoryreset`, `ot dataset init new`, `ot dataset commit active`,
`ot ifconfig up`, `ot thread start`, then `ot state`/`ot ipaddr` polls):

```sh
ESP32SIM_ROM_DIR=<dir with esp32c6_rev0_rom.elf> \
./target/release/esp32sim-c6 --boot rom --rom <…/esp32c6_rev0_rom.elf> \
  --bootloader <fw>/bootloader/bootloader.bin \
  --ptable <fw>/partition_table/partition-table.bin \
  --app <fw>/esp_ot_cli.bin --elf <fw>/esp_ot_cli.elf \
  --script ot-leader.txt --max-seconds 90 \
  --debug ieee802154 --log-periph --console uart0
```

Result: **reaches Leader** (~8 s wall for 90 emulated seconds):

```
I(17062) OPENTHREAD:[N] Mle-----------: Role detached -> leader   (dataset-init run: I(19052), below)
ot state        -> leader
ot ipaddr       -> fd7b:67b7:8fc1:607e:0:ff:fe00:fc00   (mesh-local, random dataset prefix)
                   fd7b:67b7:8fc1:607e:0:ff:fe00:800     (RLOC, RLOC16 0x0800)
                   fd7b:67b7:8fc1:607e:3c7e:8a50:b4e2:4fdd
                   fe80:0:0:0:106e:3097:1b4b:0
```

Radio trace (`--debug ieee802154`): only commands `0x42` RX_START, `0x43`
CCA_TX_START, `0x45` STOP, `0x4d`/`0x4f` TIMER0/1_STOP appear (15 TX total: 6× 61-byte
MLE advertisements on channel 19, then 67-byte leader advertisements); **zero**
`unsupported command` lines and zero first-touch (`--log-periph`) offsets inside the
IEEE802154 block at `0x600A3000`. The PHY lib logs non-fatal calibration errors
(`phy: error: chgp_cal no done!!!`, `pll_cal exceeds 2ms!!!`, `phy_init: failed to load
RF calibration data (0x1102)`) from the MODEM_BB analog block — TX/RX work regardless
(same errors in the energy-scan demo).

## Two-node proof (MLE attach) — harness in /tmp, not committed

A small Rust harness in `/tmp/opencode/thread-proof/two-node/` puts two `Machine`s on
one `esp32c6::net::Network` medium (100 µs slices, node1 staggered +1.3 s), loads the
same firmware into both, drives each console with `Machine::load_script`, and uses the
fixed dataset from the IDF ot_cli README (channel 24) for both. Env-gated host-side
bypasses isolate the blocker:

| Run | Node0 | Node1 | Result |
|---|---|---|---|
| A baseline (identical RNG streams) | `Role detached -> leader`, Partition `0x48e75173`, router 54, extaddr `ba067e91ea5e09a9` | **identical everything** (same extaddr/partition/router/IPs) | dual Leaders, never attach (46 frames exchanged, 0 collisions) |
| D node1 CLI `ot extaddr ba067e91ea5e09a9→…a8` only | leader | extaddr `…a8` | **`Role detached -> child`** |
| E2 node1 HW-RNG reseeded host-side after its factoryreset reboot only | leader | extaddr `827a2eb0e42d6ae3` | **`Role detached -> child`**, `ot state`→`child`, RLOC `…:d801` |
| C both bypasses, 180 s | leader (stable) | child (stable, `ot state`→`child`) | attach held; 45 frames, 0 collisions/drops at the medium |

Child evidence (Run C/E2): `I(17082) OPENTHREAD:[N] Mle-----------: Role detached ->
child`, `ot ipaddr` → `fd75:cbde:7c66:47bd:0:ff:fe00:d801` (leader-allocated child id).

## Blocker (the only one found): every instance clones the same random identity

OpenThread (IDF-bundled, `mac.cpp` `Mac::Mac()`) generates a **random** active
extended address at instance init (`ExtAddress::GenerateRandom()` ← platform entropy
← `esp_fill_random` ← the LPPERI hardware RNG), and RX duplicate-address protection
drops any frame whose source extaddr equals our own. The emulator's HW RNG
(`esp-periph/src/rng.rs`: `Rng::new()` = fixed `DEFAULT_SEED 0x2545f491`, folded only
with the local cycle counter; `esp32c6/src/periph.rs` `Peripherals::new()` creates it,
and `esp32c6/src/soc.rs` `reboot()` recreates `Peripherals` — wiping any seed — on
every SW reset such as `ot factoryreset`) gives every mote an identical entropy
stream, hence identical extaddr, partition ID and router-ID draws. Two Network motes
therefore ignore each other's MLE advertisements as "own frame, duplicate address"
and both become Leader. The efuse MAC path is **not** broken: `ot eui64` follows
`--mac aa:bb:cc:dd:ee:ff` exactly (`aabbccfffeddeeff`).

Suggested engine fix (radio track): seed `Rng` per instance from the node MAC inside
`Peripherals::new(mac)` (`esp32c6/src/periph.rs`, via the existing
`Rng::with_seed`), which also covers `reboot()` recreation in `esp32c6/src/soc.rs`
since it passes the same `mac`. MAC-derived seeding keeps multi-mote runs
deterministic per node (preserving the Cooja byte-for-byte reproducibility property)
while making nodes distinct. The WASM relay uses the same `Machine`/`Network`
construction, so the same fix covers it.

Not blockers, by trace evidence: MAC security offload (master-key-secured MLE attach
succeeded over the modelled MAC), enhanced ACKs v2 (never requested in these traces;
immediate ACKs suffice for attach), frame-pending table (child is rx-on FTD, no
sleepy polling), energy-based CCA (CCA_TX only ever saw frame-present busy/idle),
CSL timers (no `TIMER0/1_START` commands in the traces).

**Resolved on `md` (integration, commits `7b788772` + `28972ae3`):** the HW RNG is now
seeded from the node MAC in `Peripherals::new` (`mac_rng_seed`), so a baseline two-node
run — no extaddr/RNG manipulation at all — attaches cleanly (one node leader, the other
`Role detached -> child`; extaddrs `e2937b8ab882fe0c` / `2256efc202801df0` for the two
harness MACs). The same integration modelled synthesised version-2 enhanced ACKs with
the frame-pending bit, the frame-pending table, and energy-based CCA in
`esp32c6/src/radio.rs` (11 new `radio_thread` tests); guest-generated enhanced ACK
content (CSL/link-metric IEs) is not fetched from guest buffers, and MAC security
registers round-trip without encrypting frames (see `docs/esp32c6.md`). A WASM
802.15.4 frame relay (`esp32sim_radio154_*`) landed alongside, so a page can pump
frames between C6 instances or act as a virtual Thread node.

## Baseline (starting state, this branch)

- `cargo test -p esp32c6 --release`: **134 passed, 0 failed, 2 ignored** (incl. all
  `radio::tests::*`: filtering, HW ack tx/rx, ack timeout, CCA busy, multipan, ED).
- Energy-scan firmware natively (`web/wasm/fw/c6-energy-scan.json` images, board
  `waveshare-c6-lcd147`, 20 s): completes, `802.15.4: 661 energy scans, last channel
  16 = -71 dBm`.

## Evidence locations (this machine, not in git)

`/tmp/opencode/thread-proof/logs/`: `idf-build.log`, `ot-leader.log` (single-node),
`ot-boot15.log`, `energy-scan-native.log`, `cargo-test-esp32c6.log`,
`query-{default,aabbcc}.log` (eui64 probe), `twoA…twoE2-*.log` + `two*-harness.log`
(two-node runs A–E2), `two-node-radio-stderr.log` (Run A `--debug ieee802154`).
Firmware: `/tmp/opencode/thread-proof/ot_cli/build/`.
