// End-to-end host-bridge proof for one chip. Run from anywhere:
//   node wasm/openhw-probe/bridge-proof.mjs s3 [flash_mb]
// Drives the rebuilt WASM ABI directly (no wall-clock worker pacing).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 's3';
const flashOverride = Number(process.argv[3] || 0);
const CFG = {
  s3: { board: 'none', flash_mb: 4, psram_mb: 2, needle: 'Hello', dir: 's3' },
  c3: { board: 'esp32c3', flash_mb: 4, psram_mb: 0, dir: 'c3' },
  c6: { board: 'esp32c6', flash_mb: 4, psram_mb: 0, dir: 'c6' },
};
if (!(chip in CFG)) throw new Error(`unknown chip ${chip}`);
const cfg = CFG[chip];
const flash_mb = flashOverride || cfg.flash_mb;
const fwDir = path.join(here, 'fw', cfg.dir);
const wasmPath = path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const enc = new TextEncoder(), dec = new TextDecoder();
const wasmBytes = fs.readFileSync(wasmPath);

let wasm = null;
const logs = [], serial = [], stats = [], boards = [];
const jit = createJitHost(() => wasm);
const imports = { env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) } };
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, imports);
wasm = instance.exports;
function withBytes(buf, f) {
  const p = wasm.esp32sim_alloc(buf.length);
  try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); }
}
const withText = (s, f) => withBytes(enc.encode(s), f);

function drain() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    const kind = wasm.esp32sim_out_kind(emu, i);
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    if (kind !== 1) continue;
    let msg; try { msg = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (msg.t === 'serial') serial.push(msg.data);
    else if (msg.t === 'stat') stats.push({ time: msg.time, insns: msg.insns });
    else if (msg.t === 'board') boards.push({ name: msg.name, chip: msg.chip });
    else if (msg.t === 'emu') logs.push(msg.msg);
  }
}

const I2C_REPLY = Uint8Array.from([0xde, 0xad, 0xbe, 0xef]);
const SPI_REPLY = Uint8Array.from([0x11, 0x22, 0x33, 0x44]);
const emu = withText(cfg.board, (p, n) => wasm.esp32sim_new_bridge(p, n, flash_mb, cfg.psram_mb));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
// Host-controlled devices must be attached before `start` (attach_board_devices runs at create).
const i2cRc = withBytes(I2C_REPLY, (p, n) => wasm.esp32sim_bridge_i2c_set(emu, 0, 0x42, p, n));
const spiRc = withBytes(SPI_REPLY, (p, n) => wasm.esp32sim_bridge_spi_set(emu, 2, p, n));
wasm.esp32sim_bridge_gpio_set(emu, 4, 0);
const loads = [];
for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
  const data = fs.readFileSync(path.join(fwDir, file));
  loads.push([kind, file, withBytes(data, (p, n) => wasm.esp32sim_load(emu, kind, p, n))]);
}
if (loads.some((l) => l[2] !== 0)) throw new Error(`load failed: ${JSON.stringify(loads)} ${logs.join(' | ')}`);
if (wasm.esp32sim_boot(emu, 0) !== 0) throw new Error(`boot failed: ${logs.join(' | ')}`);
// Drive GPIO4 high immediately after boot; the guest polls it in setup().
wasm.esp32sim_bridge_gpio_set(emu, 4, 1);

const hz = wasm.esp32sim_cpu_hz(emu);
const targetCycles = hz * 20;
let rc = 0, slices = 0;
while (wasm.esp32sim_cycles(emu) < targetCycles) {
  rc = wasm.esp32sim_run(emu, 1_000_000, Date.now());
  slices++;
  drain();
  if (rc !== 0) break;
  if (serial.join('').includes('BRIDGE-DONE')) break;
}
drain();

// Capture what the guest wrote / what the bridge recorded. Output buffers must
// live INSIDE wasm memory: a JS ArrayBuffer's byteOffset is not a wasm pointer.
function outBuf(len) {
  const p = wasm.esp32sim_alloc(len);
  return { p, bytes: () => new Uint8Array(mem().slice(p, p + len)), free: () => wasm.esp32sim_free(p, len) };
}
const edgesOut = outBuf(16 * 128);
const edgeCount = wasm.esp32sim_bridge_gpio_take(emu, edgesOut.p, 128);
const edgeBuf = edgesOut.bytes();
const edges = [];
for (let i = 0; i < edgeCount; i++) {
  const o = i * 16;
  edges.push({ cycle: Number(new DataView(edgeBuf.buffer).getBigUint64(o, true)), pin: edgeBuf[o + 8], level: edgeBuf[o + 9] });
}
edgesOut.free();
const i2cOut = outBuf(256);
const i2cLen = wasm.esp32sim_bridge_i2c_take(emu, 0, 0x42, i2cOut.p, 256);
const i2cBuf = i2cOut.bytes();
i2cOut.free();
const spiOut = outBuf(256);
const spiLen = wasm.esp32sim_bridge_spi_take(emu, 2, spiOut.p, 256);
const spiBuf = spiOut.bytes();
spiOut.free();
const text = serial.join('');
const hex = (b) => Array.from(b).map((x) => x.toString(16).padStart(2, '0')).join('');
const checks = {
  board: boards.length > 0 && boards[0].chip === (chip === 's3' ? 'esp32s3' : chip === 'c3' ? 'esp32c3' : 'esp32c6'),
  boot: text.includes('2nd stage bootloader') || text.includes('ESP-ROM'),
  gpio_input: /GPIO4=1/.test(text),
  gpio_output: edges.some((e) => e.pin === 5 && e.level === 1) && edges.some((e) => e.pin === 5 && e.level === 0),
  gpio_get: (wasm.esp32sim_bridge_gpio_get(emu, 4) & 1) === 1,
  i2c_reply: new RegExp(`I2C=${hex(I2C_REPLY).toUpperCase()}`, 'i').test(text),
  i2c_capture: i2cLen > 0,
  spi_reply: new RegExp(`SPI=${hex(SPI_REPLY).toUpperCase()}`, 'i').test(text),
  spi_capture: hex(spiBuf.subarray(0, spiLen)) === '9abcdef0',
  done: text.includes('BRIDGE-DONE'),
};
const ev = {
  chip, board: cfg.board, flash_mb, psram_mb: cfg.psram_mb, wasm: path.relative(root, wasmPath),
  wasmSha256: (await import('node:crypto')).createHash('sha256').update(wasmBytes).digest('hex'),
  firmware: { rom: 'sha256 pending', app: 'sha256 pending' },
  i2cSetRc: i2cRc, spiSetRc: spiRc, loads, cpuHz: hz, slices, runRc: rc,
  cycles: wasm.esp32sim_cycles(emu), emulatedSeconds: wasm.esp32sim_cycles(emu) / hz,
  insns: wasm.esp32sim_insns(emu), boards, statCount: stats.length,
  lastStat: stats[stats.length - 1] || null,
  serialHead: text.slice(0, 900), serialTail: text.slice(-600),
  serialBytes: text.length, gpio4Get: wasm.esp32sim_bridge_gpio_get(emu, 4),
  gpioEdges: edges.slice(0, 24), gpioEdgeCount: edgeCount,
  i2cWritten: hex(i2cBuf.subarray(0, i2cLen)), i2cReply: hex(I2C_REPLY),
  spiMosi: hex(spiBuf.subarray(0, spiLen)), spiReply: hex(SPI_REPLY),
  checks, allGreen: Object.values(checks).every(Boolean),
  logsTail: logs.slice(-12),
};
const outPath = path.join(root, 'wasm', `openhw-${chip}-bridge-evidence.json`);
fs.writeFileSync(outPath, JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ allGreen: ev.allGreen, checks, seconds: ev.emulatedSeconds.toFixed(2), insns: ev.insns, gpioEdges: edgeCount, i2c: ev.i2cWritten, spi: ev.spiMosi, serialTail: ev.serialTail.slice(-200) }));
if (!ev.allGreen) process.exitCode = 2;
