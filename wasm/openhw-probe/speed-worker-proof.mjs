// Worker-level A/B: baseline worker copy (2M-cycle quanta) vs optimized worker
// (8M-cycle quanta, longer turns). Each trial boots 3 emulated seconds in a
// real browser worker and records wall time / MIPS. 2+ trials per variant.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { chromium } from '/home/danish1075/Documents/simulator/OpenHW-studio-frontend/node_modules/playwright/index.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const BASE = 'http://127.0.0.1:8792';
const chip = process.argv[2] || 'c3';
const CFG = {
  s3: { board: 'none', flash: 4, psram: 2, dir: 's3-hello', app: 'hello_world.bin', needle: 'Hello world!' },
  c3: { board: 'esp32c3', flash: 4, psram: 0, dir: 'c3-hello', app: 'hello_world.bin', needle: 'Hello world!' },
  c6: { board: 'esp32c6', flash: 4, psram: 0, dir: 'c6-hello', app: 'hello_world.bin', needle: 'Hello world!' },
  esp32: { board: 'esp32', flash: 4, psram: 0, dir: 'esp32-ble-server', app: 'app.bin', needle: 'Starting BLE work!' },
}[chip];
if (!CFG) throw new Error('unknown chip');
const dir = `/wasm/openhw-probe/fw/${CFG.dir}`;
const files = [[0, `${dir}/rom.elf`], [1, `${dir}/bootloader.bin`], [2, `${dir}/ptable.bin`], [3, `${dir}/${CFG.app}`]];

async function trial(browser, worker) {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(String(e.message)));
  const cfg = { board: CFG.board, flash: CFG.flash, psram: CFG.psram, files,
    worker: `/wasm/${worker}` };
  const t0 = performance.now();
  let done = null;
  try {
    await page.goto(`${BASE}/wasm/openhw-probe/speed-worker-page.html?worker=${encodeURIComponent(cfg.worker)}`, { waitUntil: 'load' });
    await page.evaluate((c) => window.__start(c), cfg);
    await page.waitForFunction(() => window.__evidence.done !== null || window.__evidence.error, null, { timeout: 120000 });
    done = await page.evaluate(() => window.__evidence.done);
  } catch (e) { errors.push(String(e.message).slice(0, 200)); }
  const wallMs = performance.now() - t0;
  await page.close();
  return { worker, wallMs, done, errors: errors.slice(0, 3),
    needle: !!done && done.text.includes(CFG.needle) };
}

const browser = await chromium.launch({ headless: true });
const results = [];
for (const worker of ['worker-baseline.js', 'worker-fast.js', 'worker-fast.js', 'worker-baseline.js',
  'worker-baseline.js', 'worker-fast.js']) results.push(await trial(browser, worker));
await browser.close();
const base = results.filter((r) => r.worker === 'worker-baseline.js' && r.done);
const opt = results.filter((r) => r.worker === 'worker-fast.js' && r.done);
const med = (a, k) => { const v = a.map((r) => k(r)).sort((x, y) => x - y); return v[Math.floor(v.length / 2)]; };
const summary = {
  baseline: { wallMs: med(base, (r) => r.wallMs), mips: med(base, (r) => r.done.mips), ratio: med(base, (r) => r.done.emulatedSeconds / (r.wallMs / 1000)) },
  optimized: { wallMs: med(opt, (r) => r.wallMs), mips: med(opt, (r) => r.done.mips), ratio: med(opt, (r) => r.done.emulatedSeconds / (r.wallMs / 1000)) },
};
summary.wallImprovementPct = (summary.baseline.wallMs - summary.optimized.wallMs) / summary.baseline.wallMs * 100;
const ev = {
  chip, workload: 'worker boot 3 emulated seconds',
  wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(fs.readFileSync(path.join(root, 'wasm/esp32sim-bridge.wasm'))).digest('hex'),
  workers: { baseline: 'wasm/worker-baseline.js (2M quanta, 8/25ms turns)', optimized: 'wasm/worker-fast.js (8M quanta, 20/60ms turns)' },
  results, summary,
  checks: { baselineGreen: base.length >= 2 && base.every((r) => r.needle && !r.errors.length),
    optimizedGreen: opt.length >= 2 && opt.every((r) => r.needle && !r.errors.length),
    sameEmulatedTime: base.every((r) => Math.abs(r.done.emulatedSeconds - 3) < 0.05)
      && opt.every((r) => Math.abs(r.done.emulatedSeconds - 3) < 0.05) },
};
ev.allGreen = Object.values(ev.checks).every(Boolean);
fs.writeFileSync(path.join(root, `wasm/openhw-${chip}-speed-worker-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, base: summary.baseline, opt: summary.optimized,
  improvementPct: Math.round(summary.wallImprovementPct * 10) / 10, failed: Object.entries(ev.checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
