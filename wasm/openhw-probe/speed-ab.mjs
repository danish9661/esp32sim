// Controlled A/B for harness run quanta: boot 3 emulated seconds with
// 1M-cycle slices (baseline) vs 8M-cycle slices (optimized), 2+ trials each.
//   node wasm/openhw-probe/speed-ab.mjs [chip]
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 'c3';
const CFG = {
  s3: { board: 'none', flash: 's3-hello', needle: 'Hello world!', mb: 4, psram: 2 },
  c3: { board: 'esp32c3', flash: 'c3-hello', needle: 'Hello world!', mb: 4, psram: 0 },
  c6: { board: 'esp32c6', flash: 'c6-hello', needle: 'Hello world!', mb: 4, psram: 0 },
  esp32: { board: 'esp32', flash: 'esp32-ble-server', needle: 'Starting BLE work!', mb: 4, psram: 0 },
}[chip];
if (!CFG) throw new Error('unknown chip');
const wasmBytes = fs.readFileSync(path.join(root, 'wasm/esp32sim-bridge.wasm'));
const enc = new TextEncoder(), dec = new TextDecoder();

async function trial(sliceCycles) {
  let wasm = null;
  const jit = createJitHost(() => wasm);
  const mem = () => new Uint8Array(wasm.memory.buffer);
  const logs = [], serial = [];
  const { instance } = await WebAssembly.instantiate(wasmBytes, {
    env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
  });
  wasm = instance.exports;
  const withBytes = (buf, f) => { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } };
  const e = withBytes(enc.encode(CFG.board), (p, n) => wasm.esp32sim_new(p, n, CFG.mb, CFG.psram));
  if (!e) throw new Error('create failed');
  wasm.esp32sim_set_jit(e, 1);
  const dir = path.join(here, 'fw', CFG.flash);
  const appFile = CFG.flash.endsWith('hello') ? 'hello_world.bin' : 'app.bin';
  for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, appFile]]) {
    if (withBytes(fs.readFileSync(path.join(dir, file)), (p, n) => wasm.esp32sim_load(e, kind, p, n)) !== 0) throw new Error(`load ${file} failed`);
  }
  if (wasm.esp32sim_boot(e, 0) !== 0) throw new Error('boot failed');
  const hz = wasm.esp32sim_cpu_hz(e);
  const t0 = performance.now();
  let rc = 0, slices = 0;
  while (wasm.esp32sim_cycles(e) < hz * 3) {
    rc = wasm.esp32sim_run(e, sliceCycles, Date.now());
    slices++;
    const n = wasm.esp32sim_out_take(e);
    for (let i = 0; i < n; i++) {
      if (wasm.esp32sim_out_kind(e, i) !== 1) continue;
      const p = wasm.esp32sim_out_ptr(e, i), len = wasm.esp32sim_out_len(e, i);
      let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
      if (m.t === 'serial') serial.push(m.data);
    }
    if (rc !== 0) break;
  }
  const wallMs = performance.now() - t0;
  const emuSeconds = wasm.esp32sim_cycles(e) / hz;
  const insns = wasm.esp32sim_insns(e);
  const text = serial.join('');
  const out = { sliceCycles, wallMs, emuSeconds, insns, slices, rc,
    mips: insns / (wallMs / 1000) / 1e6, ratio: emuSeconds / (wallMs / 1000),
    needle: text.includes(CFG.needle), clean: rc === 0 && !logs.some((l) => l.includes('panic')) };
  wasm.esp32sim_delete(e);
  return out;
}

const results = [];
const order = [1_000_000, 8_000_000, 8_000_000, 1_000_000, 1_000_000, 8_000_000, 8_000_000, 1_000_000];
for (const slice of order) results.push(await trial(slice));
const base = results.filter((r) => r.sliceCycles === 1_000_000);
const opt = results.filter((r) => r.sliceCycles === 8_000_000);
const med = (a, k) => a.map((r) => r[k]).sort((x, y) => x - y)[Math.floor(a.length / 2)];
const summary = {
  baseline: { emuSeconds: med(base, 'emuSeconds'), wallMs: med(base, 'wallMs'), mips: med(base, 'mips'), ratio: med(base, 'ratio'), slices: med(base, 'slices') },
  optimized: { emuSeconds: med(opt, 'emuSeconds'), wallMs: med(opt, 'wallMs'), mips: med(opt, 'mips'), ratio: med(opt, 'ratio'), slices: med(opt, 'slices') },
};
summary.wallImprovementPct = (summary.baseline.wallMs - summary.optimized.wallMs) / summary.baseline.wallMs * 100;
const ev = {
  chip, board: CFG.board, workload: 'boot 3 emulated seconds',
  wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  results, summary,
  checks: { baselineClean: base.every((r) => r.clean && r.needle), optimizedClean: opt.every((r) => r.clean && r.needle),
    sameEmulatedTime: Math.abs(summary.baseline.emuSeconds - summary.optimized.emuSeconds) < 0.01 },
};
ev.allGreen = Object.values(ev.checks).every(Boolean);
fs.writeFileSync(path.join(root, `wasm/openhw-${chip}-speed-ab-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, base: summary.baseline, opt: summary.optimized,
  improvementPct: Math.round(summary.wallImprovementPct * 10) / 10 }));
if (!ev.allGreen) process.exitCode = 2;
