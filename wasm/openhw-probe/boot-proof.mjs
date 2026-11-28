// Boot proof with the REBUILT bridge WASM, using stock esp32sim_new:
//   node wasm/openhw-probe/boot-proof.mjs s3|c3|c6
// Asserts board message, "Hello world!" and 3 emulated seconds.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 's3';
const CFG = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 8, psram_mb: 2, dir: 's3-hello' },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0, dir: 'c3-hello' },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0, dir: 'c6-hello' },
};
if (!(chip in CFG)) throw new Error(`unknown chip ${chip}`);
const cfg = CFG[chip];
const fwDir = path.join(here, 'fw', cfg.dir);
const wasmPath = path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const enc = new TextEncoder(), dec = new TextDecoder();
let wasm = null;
const logs = [], serial = [], stats = [], boards = [];
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, { env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) } });
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } }
const withText = (s, f) => withBytes(enc.encode(s), f);
function drain() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
    else if (m.t === 'stat') stats.push({ time: m.time, insns: m.insns });
    else if (m.t === 'board') boards.push({ name: m.name, chip: m.chip });
  }
}
const emu = withText(cfg.board, (p, n) => wasm.esp32sim_new(p, n, cfg.flash_mb, cfg.psram_mb));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
const loads = [];
for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'hello_world.bin']]) {
  loads.push([kind, file, withBytes(fs.readFileSync(path.join(fwDir, file)), (p, n) => wasm.esp32sim_load(emu, kind, p, n))]);
}
if (loads.some((l) => l[2] !== 0)) throw new Error(`load failed ${JSON.stringify(loads)}: ${logs.join(' | ')}`);
if (wasm.esp32sim_boot(emu, 0) !== 0) throw new Error(`boot failed: ${logs.join(' | ')}`);
const hz = wasm.esp32sim_cpu_hz(emu);
let rc = 0, slices = 0;
while (wasm.esp32sim_cycles(emu) < hz * 3) { rc = wasm.esp32sim_run(emu, 1_000_000, Date.now()); slices++; drain(); if (rc !== 0) break; }
drain();
const text = serial.join('');
const checks = {
  board: boards.length > 0 && boards[0].chip === cfg.chipName,
  serial: text.includes('Hello world!'),
  threeSeconds: wasm.esp32sim_cycles(emu) / hz >= 3,
  loads: loads.every((l) => l[2] === 0),
  clean: rc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, board: cfg.board, flash_mb: cfg.flash_mb, psram_mb: cfg.psram_mb,
  wasm: path.relative(root, wasmPath), wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  loads, cpuHz: hz, slices, runRc: rc, emulatedSeconds: wasm.esp32sim_cycles(emu) / hz,
  insns: wasm.esp32sim_insns(emu), boards, statCount: stats.length, lastStat: stats[stats.length - 1] || null,
  helloCount: (text.match(/Hello world!/g) || []).length,
  serialHead: text.slice(0, 500), serialTail: text.slice(-300), checks, allGreen: Object.values(checks).every(Boolean),
  logsTail: logs.slice(-8),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-boot-rebuilt-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ allGreen: ev.allGreen, checks, sec: ev.emulatedSeconds.toFixed(2), insns: ev.insns, hello: ev.helloCount }));
if (!ev.allGreen) process.exitCode = 2;
