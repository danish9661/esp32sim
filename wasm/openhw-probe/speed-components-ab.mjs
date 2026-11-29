// A/B for the component workload: 1M vs 8M run quanta, 2+ interleaved trials.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 'c3';
const evidence = path.join(root, `wasm/openhw-${chip}-components-evidence.json`);
const order = [1_000_000, 8_000_000, 8_000_000, 1_000_000, 1_000_000, 8_000_000];
const results = [];
for (const slice of order) {
  const env = { ...process.env, ESP32SIM_SPEED_SLICE: String(slice) };
  const r = spawnSync(process.execPath, [path.join(here, 'components-proof.mjs'), chip], { env, cwd: root, encoding: 'utf8', timeout: 300000 });
  if (r.status !== 0) throw new Error(`components proof failed with slice ${slice}: ${r.stderr.slice(-300)}`);
  const ev = JSON.parse(fs.readFileSync(evidence));
  results.push({ slice, compWallMs: ev.component.wallMs, compMips: Number(ev.component.mips),
    compEmu: Number(ev.component.emulatedSeconds), hello: ev.speed || [], components: ev.component.allGreen });
  fs.copyFileSync(evidence, path.join(root, `wasm/openhw-${chip}-components-speed-${slice}-${results.length}.json`));
}
const base = results.filter((r) => r.slice === 1_000_000);
const opt = results.filter((r) => r.slice === 8_000_000);
const med = (a, k) => a.map(k).sort((x, y) => x - y)[Math.floor(a.length / 2)];
const summary = {
  baseline: { wallMs: med(base, (r) => r.compWallMs), mips: med(base, (r) => r.compMips) },
  optimized: { wallMs: med(opt, (r) => r.compWallMs), mips: med(opt, (r) => r.compMips) },
};
summary.wallImprovementPct = (summary.baseline.wallMs - summary.optimized.wallMs) / summary.baseline.wallMs * 100;
const ev = {
  chip, workload: 'components (GPIO/I2C/SPI/PWM/ADC/I2S) via host bridge',
  wasmSha256: crypto.createHash('sha256').update(fs.readFileSync(path.join(root, 'wasm/esp32sim-bridge.wasm'))).digest('hex'),
  results, summary,
  checks: { baselineGreen: base.every((r) => r.components === true), optimizedGreen: opt.every((r) => r.components === true) },
};
ev.allGreen = Object.values(ev.checks).every(Boolean);
fs.writeFileSync(path.join(root, `wasm/openhw-${chip}-speed-components-ab-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, base: summary.baseline, opt: summary.optimized,
  improvementPct: Math.round(summary.wallImprovementPct * 10) / 10 }));
if (!ev.allGreen) process.exitCode = 2;
