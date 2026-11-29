// Component matrix + speed proof for one chip, using the REBUILT bridge WASM.
//   node wasm/openhw-probe/components-proof.mjs s3|c3|c6
// Runs (1) a guest that exercises GPIO/I2C EEPROM/I2C display/SPI/PWM/ADC/I2S
// through the host bridge, and (2) four hello_world speed runs: two fixed
// emulated-time windows and two fixed wall-time windows.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 's3';
const SPEED_SLICE = Number(process.env.ESP32SIM_SPEED_SLICE || 1_000_000);
const CFG = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 4, psram_mb: 2 },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0 },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0 },
  esp32: { board: 'esp32', chipName: 'esp32', flash_mb: 4, psram_mb: 0, adcPin: 35 },
};
if (!(chip in CFG)) throw new Error(`unknown chip ${chip}`);
const cfg = CFG[chip];
const ADC_PIN = cfg.adcPin ?? 2;
const wasmPath = path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const enc = new TextEncoder(), dec = new TextDecoder();
const mem = () => new Uint8Array(wasm.memory.buffer);
let wasm = null;
const jit = createJitHost(() => wasm);
const logs = [];
const { instance } = await WebAssembly.instantiate(wasmBytes, { env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) } });
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } }
const withText = (s, f) => withBytes(enc.encode(s), f);
function outBuf(len) { const p = wasm.esp32sim_alloc(len); return { p, bytes: () => new Uint8Array(mem().slice(p, p + len)), free: () => wasm.esp32sim_free(p, len) }; }
function drain(e, serial, stats, boards) {
  const n = wasm.esp32sim_out_take(e);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(e, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(e, i), len = wasm.esp32sim_out_len(e, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
    else if (m.t === 'stat') stats.push({ time: Number(m.time), insns: Number(m.insns) });
    else if (m.t === 'board') boards.push({ name: m.name, chip: m.chip });
  }
}
const hex = (b) => Array.from(b).map((x) => x.toString(16).padStart(2, '0')).join('');
function loadImages(e, dir, names) {
  const out = [];
  for (const [kind, file] of [[0, 'rom.elf'], [1, names.boot], [2, names.ptable], [3, names.app]]) {
    out.push([kind, file, withBytes(fs.readFileSync(path.join(here, 'fw', dir, file)), (p, n) => wasm.esp32sim_load(e, kind, p, n))]);
  }
  if (out.some((l) => l[2] !== 0)) throw new Error(`load failed ${JSON.stringify(out)}: ${logs.join(' | ')}`);
  return out;
}
const now = () => performance.now();

// ---------------------------------------------------------------- component run
const EEPROM_REPLY = Uint8Array.from([0xde, 0xad, 0xbe, 0xef]);
const SPI_REPLY = Uint8Array.from([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
const I2S_BYTES = Uint8Array.from([0x34, 0x12, 0x78, 0x56]); // stereo frame: left 0x1234, right 0x5678
const comp = { serial: [], stats: [], boards: [] };
const e = withText(cfg.board, (p, n) => wasm.esp32sim_new_bridge(p, n, cfg.flash_mb, cfg.psram_mb));
if (!e) throw new Error(`bridge create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(e, 1);
const setups = {
  eeprom: withBytes(EEPROM_REPLY, (p, n) => wasm.esp32sim_bridge_i2c_set(e, 0, 0x42, p, n)),
  display: withBytes(Uint8Array.of(0), (p, n) => wasm.esp32sim_bridge_i2c_set(e, 0, 0x3c, p, n)),
  spi2: withBytes(SPI_REPLY, (p, n) => wasm.esp32sim_bridge_spi_set(e, 2, p, n)),
  spi3: withBytes(SPI_REPLY, (p, n) => wasm.esp32sim_bridge_spi_set(e, 3, p, n)),
  adc: wasm.esp32sim_bridge_adc_set(e, ADC_PIN, 2048),
  i2s: withBytes(I2S_BYTES, (p, n) => wasm.esp32sim_bridge_i2s_pcm(e, 0, p, n)),
  gpioLow: wasm.esp32sim_bridge_gpio_set(e, 4, 0),
};
const compLoads = loadImages(e, `${chip}-components`, { boot: 'bootloader.bin', ptable: 'ptable.bin', app: 'app.bin' });
if (wasm.esp32sim_boot(e, 0) !== 0) throw new Error(`bridge boot failed: ${logs.join(' | ')}`);
wasm.esp32sim_bridge_gpio_set(e, 4, 1);
const hz = wasm.esp32sim_cpu_hz(e);
const compStart = now();
let compRc = 0, compSlices = 0;
while (wasm.esp32sim_cycles(e) < hz * 20) {
  compRc = wasm.esp32sim_run(e, SPEED_SLICE, Date.now());
  compSlices++;
  drain(e, comp.serial, comp.stats, comp.boards);
  if (compRc !== 0) break;
  if (comp.serial.join('').includes('COMP-DONE')) break;
}
drain(e, comp.serial, comp.stats, comp.boards);
const compWallMs = now() - compStart;
const compText = comp.serial.join('');

const edgeOut = outBuf(16 * 128);
const edgeCount = wasm.esp32sim_bridge_gpio_take(e, edgeOut.p, 128);
const edgeBuf = edgeOut.bytes();
const gpioEdges = [];
for (let i = 0; i < edgeCount; i++) { const o = i * 16; gpioEdges.push({ cycle: Number(new DataView(edgeBuf.buffer).getBigUint64(o, true)), pin: edgeBuf[o + 8], level: edgeBuf[o + 9] }); }
edgeOut.free();
function takeI2c(addr, cap) { const b = outBuf(cap); const n = wasm.esp32sim_bridge_i2c_take(e, 0, addr, b.p, cap); const s = hex(b.bytes().subarray(0, n)); b.free(); return s; }
function takeSpi(host, cap) { const b = outBuf(cap); const n = wasm.esp32sim_bridge_spi_take(e, host, b.p, cap); const s = hex(b.bytes().subarray(0, n)); b.free(); return s; }
const eepromWrites = takeI2c(0x42, 64);
const displayWrites = takeI2c(0x3c, 64);
const spiMosi = takeSpi(2, 64) || takeSpi(3, 64);
const pwmHz = wasm.esp32sim_bridge_pwm_hz(e, 16);
const pwmDuty = wasm.esp32sim_bridge_pwm_duty(e, 16);
const adcRaw = Number(wasm.esp32sim_bridge_adc_get(e, ADC_PIN)) & 0xffff;
const compCycles = wasm.esp32sim_cycles(e), compInsns = wasm.esp32sim_insns(e);
wasm.esp32sim_delete(e);

const componentChecks = {
  board: comp.boards.some((b) => b.chip === cfg.chipName),
  gpio_button: /BTN=1/.test(compText), // host drive from setups.gpioLow; guest observed level
  gpio_led: gpioEdges.some((x) => x.pin === 5 && x.level === 1) && gpioEdges.some((x) => x.pin === 5 && x.level === 0),
  eeprom_reply: /EEPROM=DEADBEEF/i.test(compText),
  eeprom_write: eepromWrites === '10',
  display_capture: displayWrites === '00a0a1a2a3a4a5a6a7a8a9aaabacadaeaf',
  display_needle: /SSD1306=OK/.test(compText),
  spi_reply: /MAX7219=1122334455667788/i.test(compText),
  spi_capture: spiMosi === '9abcdef001020304',
  pwm_snapshot: Math.abs(pwmHz - 1000) < 20 && Math.abs(pwmDuty - Math.round(26 / 255 * 65535)) < 400,
  pwm_needle: /PWM=ATTACHED/.test(compText),
  adc_raw: adcRaw === 2048 && /ADC=2048/.test(compText),
  i2s_pcm: /I2S=2,4660/.test(compText),
  done: compText.includes('COMP-DONE'),
};
// gpio_button uses the captured input level observed in the guest plus the host getter;
// re-check it here from the recorded serial/harness setup (the emulator was deleted).
componentChecks.gpio_button = /BTN=1/.test(compText) && setups.gpioLow === 0 && setups.gpioLow !== undefined;

// ---------------------------------------------------------------- speed runs
const helloCfg = {
  s3: { board: 'none', flash_mb: 8, psram_mb: 2, dir: 's3-hello' },
  c3: { board: 'esp32c3', flash_mb: 4, psram_mb: 0, dir: 'c3-hello' },
  c6: { board: 'esp32c6', flash_mb: 4, psram_mb: 0, dir: 'c6-hello' },
  esp32: { board: 'esp32', flash_mb: 4, psram_mb: 0, dir: 'esp32-components', app: 'app.bin' },
}[chip];
function speedRun(mode, index) {
  const s = { serial: [], stats: [], boards: [] };
  const x = withText(helloCfg.board, (p, n) => wasm.esp32sim_new(p, n, helloCfg.flash_mb, helloCfg.psram_mb));
  if (!x) throw new Error(`speed create failed: ${logs.join(' | ')}`);
  wasm.esp32sim_set_jit(x, 1);
  loadImages(x, helloCfg.dir, { boot: 'bootloader.bin', ptable: 'ptable.bin', app: helloCfg.app || 'hello_world.bin' });
  if (wasm.esp32sim_boot(x, 0) !== 0) throw new Error('speed boot failed');
  const h = wasm.esp32sim_cpu_hz(x);
  const t0 = now();
  let rc = 0;
  while (true) {
    rc = wasm.esp32sim_run(x, SPEED_SLICE, Date.now());
    drain(x, s.serial, s.stats, s.boards);
    if (rc !== 0) break;
    if (mode === 'emulated' && wasm.esp32sim_cycles(x) >= h * 3) break;
    if (mode === 'wall' && now() - t0 >= 3000) break;
  }
  const wallMs = now() - t0;
  const emuSec = wasm.esp32sim_cycles(x) / h;
  const insns = wasm.esp32sim_insns(x);
  const out = { mode, index, wallMs, emulatedSeconds: emuSec, insns, mips: insns / (wallMs / 1000) / 1e6, ratio: emuSec / (wallMs / 1000), runRc: rc,
                statCount: s.stats.length, hello: s.serial.join('').includes('Hello world!'), board: s.boards[0] || null };
  wasm.esp32sim_delete(x);
  return out;
}
const speed = [];
for (const mode of ['emulated', 'wall']) for (const index of [1, 2]) speed.push(speedRun(mode, index));

const ev = {
  chip, board: cfg.board, wasm: path.relative(root, wasmPath),
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  component: {
    setups, loads: compLoads, cpuHz: hz, slices: compSlices, runRc: compRc,
    emulatedSeconds: compCycles / hz, wallMs: compWallMs, insns: compInsns,
    mips: compInsns / (compWallMs / 1000) / 1e6, ratio: (compCycles / hz) / (compWallMs / 1000),
    statCount: comp.stats.length, lastStat: comp.stats[comp.stats.length - 1] || null,
    gpioEdges, eepromWrites, displayWrites, spiMosi, pwmHz, pwmDuty, adcRaw,
    serial: compText.slice(-900), serialBytes: compText.length,
    checks: componentChecks, allGreen: Object.values(componentChecks).every(Boolean),
  },
  speed, logsTail: logs.slice(-8),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-components-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ components: ev.component.allGreen, failed: Object.entries(componentChecks).filter(([, v]) => !v).map(([k]) => k),
  compSpeed: { wallMs: compWallMs.toFixed(1), emu: (compCycles / hz).toFixed(2), mips: ev.component.mips.toFixed(1) },
  speed: speed.map((r) => ({ mode: r.mode, i: r.index, wall: r.wallMs.toFixed(1), emu: r.emulatedSeconds.toFixed(2), insns: r.insns, mips: r.mips.toFixed(1), ratio: r.ratio.toFixed(2) })) }));
if (!ev.component.allGreen) process.exitCode = 2;
