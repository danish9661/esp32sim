// Gap 2 proof: emulated-time latency from a page-side HCI reply to the guest's next HCI
// command, with small run slices so the page replies immediately after each guest packet.
//   node wasm/openhw-probe/ble-hci-latency-proof.mjs [s3|c3|c6|esp32] [sliceCycles]
// The injected VHCI task polls each tick; a pushed packet is picked up at that poll, not
// at the next coarse run slice. Every delta below is measured on the wasm cycle clock.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { answer, opcode } from './ble-hci-controller.mjs';

const chip = process.argv[2] || 'c3';
const slice = Number(process.argv[3] || 4096);
if (!Number.isInteger(slice) || slice < 64 || slice > 1_000_000) throw new Error('sliceCycles must be 64..1000000');
const r = await setup(chip);
const t0 = performance.now();
const pairs = [];
let lastPushCycle = null, lastPushOpcode = null, pending = false;
let slices = 0, runRc = 0, seenReset = false;
while (slices < 4000) {
  runRc = r.run(slice);
  slices++;
  const packets = r.takeHci();
  for (const p of packets) {
    const op = opcode(p);
    if (lastPushCycle !== null && pending) {
      const cycles = r.cycles() - lastPushCycle;
      pairs.push({ replyTo: lastPushOpcode, nextCommand: `0x${op.toString(16).padStart(4, '0')}`,
        replyAtCycle: lastPushCycle, commandAtCycle: r.cycles(), cycles,
        microSeconds: cycles / (r.hz / 1e6), tx: hex(p), sliceCycles: slice });
      pending = false;
    }
    if (op === 0x0c03) seenReset = true;
    for (const reply of answer(p)) {
      const rc = r.push(reply);
      if (rc !== 0) throw new Error(`push failed at cycle ${r.cycles()}`);
      lastPushCycle = r.cycles();
      lastPushOpcode = `0x${op.toString(16).padStart(4, '0')}`;
      pending = true;
    }
  }
  if (runRc !== 0 || (seenReset && pairs.length >= 20)) break;
}
const cycles = pairs.map((p) => p.cycles).sort((a, b) => a - b);
const stat = cycles.length ? {
  count: cycles.length, min: cycles[0], max: cycles[cycles.length - 1],
  median: cycles[Math.floor(cycles.length / 2)], mean: Math.round(cycles.reduce((a, b) => a + b, 0) / cycles.length),
} : null;
const checks = {
  booted: r.bootRc === 0 && r.bleRc === 0 && r.forwardRc === 0,
  sawRoundTrips: pairs.length >= 8,
  boundedLatency: !!stat && stat.max <= 2_000_000,
  monotonicallyResponding: pairs.every((p) => p.cycles > 0),
  runClean: runRc === 0 && !r.logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, sliceCycles: slice, firmware: r.firmware,
  wasm: 'wasm/esp32sim-bridge.wasm', wasmSha256: crypto.createHash('sha256').update(r.wasmBytes).digest('hex'),
  cpuHz: r.hz, slices, emulatedSeconds: r.cycles() / r.hz, insns: r.insns(),
  wallMs: performance.now() - t0, stat, pairs,
  note: 'latency is an upper bound: the guest command is observed at the end of the run slice in which it appeared, so add at most sliceCycles of observation error',
  checks, allGreen: Object.values(checks).every(Boolean),
  serialTail: r.text().slice(-200), logsTail: r.logs.slice(-6),
};
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-latency-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, stat, slice, wallMs: Math.round(ev.wallMs),
  failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
