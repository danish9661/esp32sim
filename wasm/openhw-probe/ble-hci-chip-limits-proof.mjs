// Direct evidence for chips with no VHCI surface in this tree: S31, P4, P4+C6.
// We try to install the virtual BLE controller with a real ELF and record the
// exact ABI result and host log. No fake registration is added.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';
import { rootDir, CHIPS } from './ble-hci-runner.mjs';

const wasmBytes = fs.readFileSync(path.join(rootDir, 'wasm/esp32sim-bridge.wasm'));
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [];
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } }
const elf = fs.readFileSync(path.join(rootDir, 'wasm/openhw-probe/fw/c3-ble-server/app.elf'));
const cases = [
  { chip: 's31', board: 'esp32s31', flash_mb: 4, psram_mb: 0 },
  { chip: 'p4', board: 'esp32p4', flash_mb: 2, psram_mb: 0 },
  { chip: 'p4-c6', board: 'esp32p4+c6', flash_mb: 2, psram_mb: 0 },
  { chip: 'c3-control', board: CHIPS.c3.board, flash_mb: 4, psram_mb: 0 },
];
const results = [];
for (const c of cases) {
  logs.length = 0;
  const e = withBytes(enc.encode(c.board), (p, n) => wasm.esp32sim_new(p, n, c.flash_mb, c.psram_mb));
  if (!e) { results.push({ ...c, create: 'failed' }); continue; }
  const bleRc = withBytes(elf, (p, n) => wasm.esp32sim_ble_virtual(e, p, n));
  const fwdRc = wasm.esp32sim_ble_forward(e, 1);
  results.push({ ...c, bleRc, forwardingRc: fwdRc, log: logs.slice(-3) });
  wasm.esp32sim_delete(e);
}
const ev = {
  wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  elf: 'wasm/openhw-probe/fw/c3-ble-server/app.elf (has the required VHCI symbols on C3)',
  results,
  sourceFacts: {
    s31: 'esp32s31/src/soc.rs impl Soc has no function_hooks/function_hook and no enable_ble; esp32s31/src/bus.rs has no ble field or VHCI intercept',
    p4: 'MachineApi for CoSim routes bus() to the P4 bus and exposes only C6 WiFi; esp32p4/src/coproc.rs models SDIO boot/flash/EN/faults with no hci/vhci',
  },
  note: 'the C3 control must install BLE (rc 0); the other chips must refuse (rc 1 with a host log naming the missing capability)',
};
const checks = {
  c3ControlWorks: results.find((r) => r.chip === 'c3-control')?.bleRc === 0,
  s31Refused: results.find((r) => r.chip === 's31')?.bleRc === 1,
  p4Refused: results.find((r) => r.chip === 'p4')?.bleRc === 1,
  p4c6Refused: results.find((r) => r.chip === 'p4-c6')?.bleRc === 1,
  s31Reason: results.find((r) => r.chip === 's31')?.log.join(' ').includes('BLE is unsupported'),
};
ev.checks = checks; ev.allGreen = Object.values(checks).every(Boolean);
fs.writeFileSync(path.join(rootDir, 'wasm/openhw-chip-vhci-limits-evidence.json'), JSON.stringify(ev, null, 2));
console.log(JSON.stringify({ ok: ev.allGreen, results: results.map((r) => [r.chip, r.bleRc, r.log]) }));
if (!ev.allGreen) process.exitCode = 2;
