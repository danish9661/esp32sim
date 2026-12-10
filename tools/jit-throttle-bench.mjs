#!/usr/bin/env node
// JIT throttle bench (fix/jit-perf): boot an Arduino-ESP32 S3 sketch through the WASM
// ABI the way the page worker does (esp32sim_set_jit(emu,1), 2M-cycle slices), and
// measure (a) the engine ceiling in guest cycles/wall second over the compute loop,
// (b) the delay(2000) wall cost between the sketch's D0/D1 markers, with jit_stats
// snapshots at both markers (idle fast-forward evidence: cycles advanced vs
// instructions retired while waiting), and (c) the fused-loop fire count.
//
//   ESP32SIM_WASM=path BENCH_APP=app.bin BENCH_BOOTLOADER=boot.bin BENCH_PTABLE=pt.bin \
//   BENCH_ROM=esp32s3_rev0_rom.elf node tools/jit-throttle-bench.mjs
//
// BENCH_GUEST_CYCLES: guest cycles to run in the ceiling phase (default 720M = 3 guest-s
// at 240 MHz). Throttle ratios are reported against 240 MHz x1/x2 and the 40 MHz
// tickMHz preset x2 (80M cycles/s needed for 100%), which are clock-preset arithmetic
// on the measured ceiling, not separate runs.
import { readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../web/wasm/jit.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const wasmBytes = readFileSync(process.env.ESP32SIM_WASM || join(root, 'web', 'wasm', 'esp32sim.wasm'));
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [];
let w;
const blockJit = createJitHost(() => w);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...blockJit.imports, host_profile_now: () => performance.now(), host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
w = instance.exports;
const mem = () => new Uint8Array(w.memory.buffer);
const withBytes = (bytes, f) => { const p = w.esp32sim_alloc(bytes.length); mem().set(bytes, p); try { return f(p, bytes.length); } finally { w.esp32sim_free(p, bytes.length); } };

const jitStats = () => {
  if (!w.esp32sim_jit_stats) return null;
  const p = w.esp32sim_alloc(13 * 8);
  try {
    const n = w.esp32sim_jit_stats(emu, p, 13);
    const names = ['jit_enabled', 'blocks_built', 'block_flushes', 'blocks_compiled', 'resident_blocks',
      'translated_instructions', 'jit_retired_instructions', 'interpreted_instructions', 'fallbacks',
      'cache_hits', 'code_bytes', 'fused_loop_fires', 'insn_count'];
    const out = {};
    const dv = new DataView(w.memory.buffer);
    for (let i = 0; i < n; i++) out[names[i]] = Number(dv.getBigUint64(p + i * 8, true));
    return out;
  } finally { w.esp32sim_free(p, 13 * 8); }
};

const emu = withBytes(enc.encode('none'), (p, n) => w.esp32sim_new(p, n, 4, 0));
if (!emu) throw new Error(`esp32sim_new returned null: ${logs.join(' | ')}`);
const loads = [
  [0, process.env.BENCH_ROM],
  [1, process.env.BENCH_BOOTLOADER],
  [2, process.env.BENCH_PTABLE],
  [3, process.env.BENCH_APP],
];
for (const [kind, file] of loads) {
  if (!file) throw new Error(`missing BENCH_* file for kind ${kind}`);
  const rc = withBytes(new Uint8Array(readFileSync(file)), (p, n) => w.esp32sim_load(emu, kind, p, n));
  if (rc !== 0) throw new Error(`load kind ${kind} (${file}) failed: ${logs.join(' | ')}`);
}
w.esp32sim_set_jit(emu, process.env.ESP32SIM_NO_WASM_JIT ? 0 : 1);
if (w.esp32sim_boot(emu, 0) !== 0) throw new Error(`boot failed: ${logs.join(' | ')}`);
const hz = w.esp32sim_cpu_hz(emu);
let text = '';
const marks = {};
const snaps = {};
const spdSamples = []; // {wall, total, millis} as SPD lines arrive
let spdSeen = 0;
const drain = (now) => {
  const n = w.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    const kind = w.esp32sim_out_kind(emu, i), p = w.esp32sim_out_ptr(emu, i), len = w.esp32sim_out_len(emu, i);
    if (kind !== 1) continue;
    const msg = JSON.parse(dec.decode(mem().subarray(p, p + len)));
    if (msg.t !== 'serial') continue;
    text += msg.data;
    for (const name of ['D0', 'D1', 'SPEED_READY']) {
      if (!(name in marks) && new RegExp(`(^|\\n)${name}\\s*(\\r?\\n|$)`).test(text)) { marks[name] = now; snaps[name] = { cycles: w.esp32sim_cycles(emu), insns: w.esp32sim_insns(emu), stats: jitStats() }; }
    }
    const lines = text.split(/\r?\n/);
    while (spdSeen < lines.length - 1) { // last element is a partial line
      const l = lines[spdSeen++].trim();
      if (l.startsWith('SPD ')) { const [total, millis] = l.slice(4).split(/\s+/).map(Number); if (Number.isFinite(total) && Number.isFinite(millis)) spdSamples.push({ wall: now, total, millis }); }
    }
  }
};
const targetCycles = Number(process.env.BENCH_GUEST_CYCLES || 720_000_000);
const c0 = w.esp32sim_cycles(emu);
const t0 = performance.now();
let lastReport = t0;
while (w.esp32sim_cycles(emu) - c0 < targetCycles) {
  const rc = w.esp32sim_run(emu, 2_000_000, Date.now());
  if (rc !== 0) throw new Error(`esp32sim_run stopped with ${rc}: ${logs.slice(-3).join(' | ')}`);
  drain(performance.now());
  const now = performance.now();
  if (now - lastReport > 5000) { lastReport = now; console.error(`... ${(w.esp32sim_cycles(emu) / hz).toFixed(1)} guest-s, ${(text.match(/SPD /g) || []).length} SPD lines`); }
}
drain(performance.now());
const wallS = (performance.now() - t0) / 1000;
const guestCycles = w.esp32sim_cycles(emu) - c0;
const cycPerS = guestCycles / wallS;
const spd = text.split(/\r?\n/).map(l => l.trim()).filter(l => l.startsWith('SPD ')).map(l => l.slice(4).split(/\s+/).map(Number)).filter(v => v.length === 2 && v.every(Number.isFinite));
const delayWallMs = marks.D0 && marks.D1 ? marks.D1 - marks.D0 : NaN;
const result = {
  hz, guestCycles, wallS: +wallS.toFixed(3),
  cyclesPerWallS: Math.round(cycPerS),
  realtimeAt240x1: +(cycPerS / 240e6).toFixed(3),
  realtimeAt240x2: +(cycPerS / 480e6).toFixed(3),
  realtimeAtTick40x2: +(cycPerS / 80e6).toFixed(3),
  spdLines: spd.length,
  spdFirst: spd[0] ?? null, spdLast: spd[spd.length - 1] ?? null,
  // Compute-phase ceiling from consecutive SPD samples (the frontend cell's method):
  // guest-millis delta over wall-millis delta between first and last sampled lines.
  compute: spdSamples.length >= 2 ? (() => {
    const a = spdSamples[0], b = spdSamples[spdSamples.length - 1];
    const wallMs = b.wall - a.wall, guestMs = b.millis - a.millis, iters = b.total - a.total;
    return {
      samples: spdSamples.length, wallMs: Math.round(wallMs), guestMs, iters,
      loopsPerWallS: Math.round(iters * 1000 / wallMs), loopsPerGuestS: Math.round(iters * 1000 / guestMs),
      realtime: +(guestMs / wallMs).toFixed(3),
      guestCyclesPerS: Math.round(guestMs / wallMs * 240e6),
    };
  })() : null,
  delayWallMs: Number.isFinite(delayWallMs) ? Math.round(delayWallMs) : null,
  delayGuestPerWall: Number.isFinite(delayWallMs) ? +(2000 / delayWallMs).toFixed(3) : null,
  jitStats: jitStats(),
  statsAtD0: snaps.D0?.stats ?? null, statsAtD1: snaps.D1?.stats ?? null,
  cyclesBetweenD0D1: snaps.D0 && snaps.D1 ? snaps.D1.cycles - snaps.D0.cycles : null,
  insnsBetweenD0D1: snaps.D0 && snaps.D1 ? snaps.D1.insns - snaps.D0.insns : null,
  blockJit: { ...blockJit.stats, instructions: w.esp32sim_block_jit_insns?.(emu) },
  serialTail: text.slice(-300),
};
console.log(JSON.stringify(result, null, 2));
w.esp32sim_delete(emu);
