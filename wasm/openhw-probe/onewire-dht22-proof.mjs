// DHT22 / 1-Wire host-truth proof on the three RISC chips. The guest is a
// bit-banged Arduino sketch; the host sees its start edge through the bridge's
// GPIO-edge capture and replies on the exact script timeline via the additive
// `esp32sim_bridge_gpio_schedule` export. No RMT model or DHT component stand-in.
//   node wasm/openhw-probe/onewire-dht22-proof.mjs [s3|c3|c6]
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 's3';
const CFG = {
  s3: { board: 'none', rom: 'esp32s3_rev0_rom.elf', flashMb: 4, psramMb: 2 },
  c3: { board: 'esp32c3', rom: 'esp32c3_rev3_rom.elf', flashMb: 4, psramMb: 0 },
  c6: { board: 'esp32c6', rom: 'esp32c6_rev0_rom.elf', flashMb: 4, psramMb: 0 },
};
if (!(chip in CFG)) throw new Error(`unknown chip ${chip}`);
const cfg = CFG[chip];
const fwDir = path.join(here, 'fw', `${chip}-dht22`);
const wasmPath = path.join(root, 'wasm/esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [], serial = [];
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
const required = ['esp32sim_bridge_gpio_schedule', 'esp32sim_bridge_gpio_take', 'esp32sim_bridge_gpio_set'];
const missing = required.filter((n) => typeof wasm[n] !== 'function');
if (missing.length) throw new Error(`WASM is missing the one-wire ABI: ${missing.join(', ')}`);
function withBytes(buf, f) {
  const p = wasm.esp32sim_alloc(buf.length);
  try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); }
}
const emu = withBytes(enc.encode(cfg.board), (p, n) => wasm.esp32sim_new_bridge(p, n, cfg.flashMb, cfg.psramMb));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
const rom = fs.readFileSync(path.join(root, 'web/wasm/fw', cfg.rom));
const flash = fs.readFileSync(path.join(fwDir, 'flash.bin'));
const romRc = withBytes(rom, (p, n) => wasm.esp32sim_load(emu, 0, p, n));
const flashRc = withBytes(flash, (p, n) => wasm.esp32sim_load(emu, 5, p, n));
const bootRc = wasm.esp32sim_boot(emu, 0);
const hz = wasm.esp32sim_cpu_hz(emu);
const cycPerUs = hz / 1_000_000;

// DHT22 payload: 61.2 % RH (0x0264), 27.3 C (0x0111), checksum 0x78.
const bytes = [0x02, 0x64, 0x01, 0x11, 0x78];
const bits = [];
for (const b of bytes) for (let i = 7; i >= 0; i--) bits.push((b >> i) & 1);
function scheduleReply(release) {
  const ev = [];
  const at = (us) => Math.round(release + us * cycPerUs);
  ev.push([at(2), 4, 0], [at(82), 4, 1]);         // 80 us presence low, 80 us high
  bits.forEach((bit, i) => {
    const lo = 160 + i * 1200;
    ev.push([at(lo), 4, 0], [at(lo + (bit ? 800 : 400)), 4, 1]);
  });
  ev.push([at(160 + bits.length * 1200 + 200), 4, 1]);
  const buf = new Uint8Array(ev.length * 10);
  const dv = new DataView(buf.buffer);
  ev.forEach(([cycle, pin, level], i) => {
    dv.setBigUint64(i * 10, BigInt(cycle), true);
    buf[i * 10 + 8] = pin;
    buf[i * 10 + 9] = level ? 1 : 0;
  });
  return withBytes(buf, (p, n) => wasm.esp32sim_bridge_gpio_schedule(emu, p, n));
}

const capEdge = 16 * 256;
const ep = wasm.esp32sim_alloc(capEdge);
let scheduled = 0, scheduledAt = null, lowAt = null, highAt = null;
function drainEdges() {
  const n = Number(wasm.esp32sim_bridge_gpio_take(emu, ep, capEdge)) || 0;
  const dv = new DataView(mem().buffer, ep, 16 * n);
  for (let i = 0; i < n; i++) {
    const cycle = Number(dv.getBigUint64(i * 16, true));
    const pin = dv.getUint8(i * 16 + 8);
    const high = dv.getUint8(i * 16 + 9) !== 0;
    if (pin !== 4 || scheduled) continue;
    if (!high && lowAt === null) {
      lowAt = cycle;
      // The sketch holds the line low for 18 ms. Queue the whole reply now,
      // before the release; waiting for the release edge itself would make
      // the first 20+ us slots already past at the next run boundary.
      const release = cycle + Math.round(18_000 * cycPerUs);
      const rc = scheduleReply(release);
      if (rc > 0) { scheduled = rc; scheduledAt = release; }
    } else if (high && lowAt !== null && highAt === null) highAt = cycle;
  }
}
function drainSerial() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
}
let slices = 0, runRc = 0, text = '';
while (slices < 250 && !text.includes('DHT_DONE')) {
  runRc = wasm.esp32sim_run(emu, 1_000_000, Date.now());
  slices++;
  drainEdges();
  drainSerial();
  text = serial.join('');
}
drainSerial();
const checks = {
  loads: romRc === 0 && flashRc === 0,
  boot: bootRc === 0 && text.includes('DHT_READY'),
  guestStartEdge: lowAt !== null && highAt !== null && highAt > lowAt,
  hostScheduledReply: scheduled === 83,
  decodedHumidity: text.includes('DHT22_H:612'),
  decodedTemperature: text.includes('T:273'),
  checksumOk: text.includes('CK:120 OK:1'),
  completed: text.includes('DHT_DONE'),
  runClean: runRc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, boardArg: cfg.board, wasm: path.relative(root, wasmPath), wasmSha256: sha(wasmBytes),
  firmware: { flash: sha(flash), sketch: sha(fs.readFileSync(path.join(fwDir, 'dht22.ino'))), rom: sha(rom) },
  abi: { schedule: 'esp32sim_bridge_gpio_schedule(e, ptr, cap) -> accepted records', record: 'u64le cycle, u8 pin, u8 level (10 bytes)' },
  payload: { humidityRaw: 612, temperatureRaw: 273, checksum: 0x78, bytes, bits: bits.join('') },
  timing: { cpuHz: hz, cyclesPerUs: cycPerUs, guestLowCycle: lowAt, guestReleaseCycle: highAt, scheduledAt, scheduledEvents: scheduled },
  loads: { rom: romRc, flash: flashRc, boot: bootRc }, slices, runRc,
  serialTail: text.slice(-800), logsTail: logs.slice(-8),
  checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-onewire-dht22-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, 'one-wire', JSON.stringify({
  ok: ev.allGreen, scheduled, lowAt, highAt,
  failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  serialTail: text.slice(-180),
}));
if (!ev.allGreen) process.exitCode = 2;
