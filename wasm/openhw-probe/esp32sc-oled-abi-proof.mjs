// Reproduce the browser esp32sc OLED scenario directly against the WASM ABI.
// Uses the exact compiled merged .bin from the frontend backend, the same mask
// ROM ELF and the same load/boot/run sequence as esp32sc-runner.ts.
//   node wasm/openhw-probe/esp32sc-oled-abi-proof.mjs [path-to-compile.json]
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const frontend = path.resolve(root, '../../OpenHW-studio-frontend');
const compiledPath = process.argv[2] || '/tmp/opencode/esp32sc-oled-compile.json';
const compiled = JSON.parse(fs.readFileSync(compiledPath, 'utf8'));
const merged = Buffer.from(compiled.artifacts.bin.data, 'base64');
const rom = fs.readFileSync(path.join(frontend, 'public/firmware/esp32sc_rev300_rom.elf'));
const wasmBytes = fs.readFileSync(path.join(root, 'wasm/esp32sim-bridge.wasm'));
const enc = new TextEncoder(), dec = new TextDecoder();
let wasm = null;
const jit = createJitHost(() => wasm);
const logs = [];
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(new Uint8Array(wasm.memory.buffer, p, n))) },
});
wasm = instance.exports;
const withBytes = (buf, f) => {
  const p = wasm.esp32sim_alloc(buf.length);
  try { new Uint8Array(wasm.memory.buffer, p, buf.length).set(buf); return f(p, buf.length); }
  finally { wasm.esp32sim_free(p, buf.length); }
};
const withText = (s, f) => withBytes(enc.encode(s), f);
const e = withText('esp32', (p, n) => wasm.esp32sim_new_bridge(p, n, 4, 0));
if (!e) throw new Error(`bridge create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(e, 1);
const attached = withBytes(new Uint8Array(32).fill(0xff), (p, n) => wasm.esp32sim_bridge_i2c_set(e, 0, 0x3c, p, n));
const loadRom = withBytes(rom, (p, n) => wasm.esp32sim_load(e, 0, p, n));
const loadFlash = withBytes(merged, (p, n) => wasm.esp32sim_load(e, 5, p, n));
const bootRc = wasm.esp32sim_boot(e, 0);
const serial = [];
function drain() {
  const n = wasm.esp32sim_out_take(e);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(e, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(e, i), len = wasm.esp32sim_out_len(e, i);
    let m; try { m = JSON.parse(dec.decode(new Uint8Array(wasm.memory.buffer, p, len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
}
const hz = wasm.esp32sim_cpu_hz(e);
let rc = 0;
for (let i = 0; i < 40; i++) {
  rc = wasm.esp32sim_run(e, 1_000_000, Date.now());
  drain();
  if (rc !== 0 || serial.join('').includes('SC_OLED_HELLO')) break;
}
const out = () => {
  const p = wasm.esp32sim_alloc(256);
  const n = wasm.esp32sim_bridge_i2c_take(e, 0, 0x3c, p, 256);
  const hex = Array.from(new Uint8Array(wasm.memory.buffer, p, n)).map((b) => b.toString(16).padStart(2, '0')).join('');
  wasm.esp32sim_free(p, 256);
  return hex;
};
const first = out();
let more = '';
for (let i = 0; i < 10; i++) {
  wasm.esp32sim_run(e, 1_000_000, Date.now());
  drain();
  more += out();
}
const text = serial.join('');
const report = {
  wasmSha: (await import('node:crypto')).createHash('sha256').update(wasmBytes).digest('hex'),
  mergedBytes: merged.length, romBytes: rom.length,
  attached, loadRom, loadFlash, bootRc, hz, cycles: wasm.esp32sim_cycles(e), rc,
  serialHead: text.slice(0, 900), needle: text.includes('SC_OLED_HELLO'),
  i2cWritesFirst: first, i2cWritesMore: more, logsTail: logs.slice(-4),
};
console.log(JSON.stringify(report, null, 2));
wasm.esp32sim_delete(e);
