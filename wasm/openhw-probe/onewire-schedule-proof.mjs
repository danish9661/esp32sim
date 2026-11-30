// Host-truth proof of the additive one-wire GPIO timeline ABI:
//   esp32sim_bridge_gpio_schedule(e, ptr, cap) -> accepted records
//   esp32sim_bridge_gpio_take(e, ptr, cap)     -> guest output edges
// The page observes the guest's start edge through the bridge and schedules
// replies on the script timeline with exact virtual-cycle timestamps. DHT22
// guest-library decode at stock 26/70 us pulses is NOT claimed (see receipt).
//   node wasm/openhw-probe/onewire-schedule-proof.mjs [s3|c3|c6]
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
const required = ['esp32sim_bridge_gpio_schedule', 'esp32sim_bridge_gpio_take', 'esp32sim_bridge_gpio_get'];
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

// 1. Guest output edges: the bit-banged sketch pulls GPIO4 low for 18 ms.
const capEdge = 16 * 256;
const ep = wasm.esp32sim_alloc(capEdge);
let lowAt = null, slices = 0, runRc = 0, text = '';
function drain() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
  const k = Number(wasm.esp32sim_bridge_gpio_take(emu, ep, capEdge)) || 0;
  if (lowAt === null && k) {
    const dv = new DataView(mem().buffer, ep, 16 * k);
    for (let i = 0; i < k; i++) {
      if (dv.getUint8(i * 16 + 8) === 4 && dv.getUint8(i * 16 + 9) === 0) {
        lowAt = Number(dv.getBigUint64(i * 16, true));
        break;
      }
    }
  }
}
while (slices < 60 && lowAt === null) {
  runRc = wasm.esp32sim_run(emu, 1_000_000, Date.now());
  slices++;
  drain();
  text = serial.join('');
}

// 2. Host reply on the script timeline. Three transitions far enough apart
//    for the host's 20k-cycle sampling loop to observe each one.
const now = wasm.esp32sim_cycles(emu);
const t0 = Math.round(now + 200_000);
const events = [[t0, 4, 0], [t0 + 200_000, 4, 1], [t0 + 400_000, 4, 0]];
const buf = new Uint8Array(events.length * 10);
const dv = new DataView(buf.buffer);
events.forEach(([at, pin, level], i) => {
  dv.setBigUint64(i * 10, BigInt(at), true);
  buf[i * 10 + 8] = pin;
  buf[i * 10 + 9] = level;
});
const accepted = withBytes(buf, (p, n) => wasm.esp32sim_bridge_gpio_schedule(emu, p, n));
const levelAt = [];
for (let i = 0; i < 80; i++) {
  wasm.esp32sim_run(emu, 10_000, Date.now());
  levelAt.push([Math.round(wasm.esp32sim_cycles(emu)), Number(wasm.esp32sim_bridge_gpio_get(emu, 4)) & 1]);
  drain();
}
text = serial.join('');
const observed = [];
for (const [, level] of levelAt) if (!observed.length || observed[observed.length - 1] !== level) observed.push(level);
const expected = [0, 1, 0];
const checks = {
  loads: romRc === 0 && flashRc === 0,
  boot: bootRc === 0 && text.includes('DHT_READY'),
  guestStartEdgeCaptured: lowAt !== null,
  scheduleAccepted: accepted === 3,
  hostLevelsObserved: expected.every((v, i) => observed[i] === v),
  runClean: runRc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, boardArg: cfg.board, wasm: path.relative(root, wasmPath), wasmSha256: sha(wasmBytes),
  firmware: { flash: sha(flash), sketch: sha(fs.readFileSync(path.join(fwDir, 'dht22.ino'))), rom: sha(rom) },
  abi: { schedule: 'esp32sim_bridge_gpio_schedule(e, ptr, cap) -> accepted records', record: 'u64le cycle, u8 pin, u8 level (10 bytes)', take: 'esp32sim_bridge_gpio_take(e, ptr, cap) -> 16-byte edges' },
  cpuHz: hz, slices, runRc, guestStartCycle: lowAt,
  scheduled: events.map(([at, pin, level]) => ({ at, pin, level })), accepted,
  sampledTransitions: observed, sampledLevels: levelAt.slice(0, 80),
  limit: 'DHT22 library decode at stock 26/70 us pulses is not claimed: the guest GPIO polling loop in this engine costs more than the pulse width. The bridge timeline itself is proven with wider, host-scheduled levels.',
  serialTail: text.slice(-400), logsTail: logs.slice(-6),
  checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-onewire-schedule-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, 'one-wire schedule', JSON.stringify({
  ok: ev.allGreen, lowAt, accepted, observed,
  failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
}));
if (!ev.allGreen) process.exitCode = 2;
