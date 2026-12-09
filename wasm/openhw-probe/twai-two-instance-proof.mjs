// Two-instance TWAI/CAN proof over the WASM CAN ABI — no worker, no wall-clock pacing:
// two C6 emulators (two instances of the module), each running the examples/twai-loopback
// firmware, pumped frame-by-frame between them (`can_take` -> `can_receive` with the
// drained ctrl/id/flags) after every 1 ms run slice. Exit 0 iff both nodes pass their
// loopback self-test, each node receives the other's OBD-II request (id 0x7DF) and
// answers it (TWAI_OBD_RESP, id 0x7E8), the answers are received back, and a crafted
// extended-ID frame injected host-side into node1 is received and logged there.
// Anything missing — firmware, ROM, a stale module without the CAN exports — is a loud
// exit 2, never a silent pass.
//
//   node wasm/openhw-probe/twai-two-instance-proof.mjs
//
// Env: TWAI_FW_DIR (default /tmp/opencode/twai-fw-c6, the esp32c6 build of
// examples/twai-loopback), ESP32SIM_ROM_DIR (default <repo>/web/wasm/fw),
// ESP32SIM_WASM (default <repo>/web/wasm/esp32sim.wasm, from tools/wasm-build.sh),
// CAN_PROOF_TIMEOUT_S (wall-clock cap, default 300).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const enc = new TextEncoder(), dec = new TextDecoder();
const wallCapMs = Number(process.env.CAN_PROOF_TIMEOUT_S || 300) * 1000;
const t0 = Date.now();
const timedOut = () => Date.now() - t0 > wallCapMs;
function fail(msg, extra = '') {
  console.log(`TWAI TWO-INSTANCE PROOF: FAIL (exit 2) — ${msg}${extra ? '\n' + extra : ''}`);
  process.exit(2);
}

const fwDir = process.env.TWAI_FW_DIR || '/tmp/opencode/twai-fw-c6';
const fwFiles = { 1: 'bootloader/bootloader.bin', 2: 'partition_table/partition-table.bin', 3: 'twai_loopback.bin' };
for (const f of Object.values(fwFiles)) {
  if (!fs.existsSync(path.join(fwDir, f))) fail(`TWAI firmware absent: ${path.join(fwDir, f)} not found (set TWAI_FW_DIR; build examples/twai-loopback for esp32c6)`);
}
const romDir = process.env.ESP32SIM_ROM_DIR || path.join(root, 'web/wasm/fw');
const romPath = path.join(romDir, 'esp32c6_rev0_rom.elf');
if (!fs.existsSync(romPath)) fail(`C6 mask ROM absent: ${romPath} not found (set ESP32SIM_ROM_DIR)`);
const wasmPath = process.env.ESP32SIM_WASM || path.join(root, 'web/wasm/esp32sim.wasm');
if (!fs.existsSync(wasmPath)) fail(`WASM module absent: ${wasmPath} not found (run tools/wasm-build.sh)`);
const wasmBytes = fs.readFileSync(wasmPath);
const exports = WebAssembly.Module.exports(new WebAssembly.Module(wasmBytes)).map((e) => e.name);
for (const name of ['esp32sim_can_receive', 'esp32sim_can_take', 'esp32sim_can_ctrl', 'esp32sim_can_id', 'esp32sim_can_flags']) {
  if (!exports.includes(name)) fail(`WASM module ${wasmPath} does not export ${name}: rebuild with tools/wasm-build.sh`);
}

// One C6 emulator: its own module instance and serial log.
async function makeNode(label) {
  const node = { label, wasm: null, emu: 0, serial: '', hz: 160e6, frames: 0, rc: {} };
  const jit = createJitHost(() => node.wasm);
  const mem = () => new Uint8Array(node.wasm.memory.buffer);
  node.mem = mem;
  node.withBytes = (buf, f) => { const p = node.wasm.esp32sim_alloc(Math.max(buf.length, 1)); try { mem().set(buf, p); return f(p, buf.length); } finally { node.wasm.esp32sim_free(p, Math.max(buf.length, 1)); } };
  const { instance } = await WebAssembly.instantiate(wasmBytes, { env: { ...jit.imports, host_log: (p, n) => { /* guest panic/log hook: keep node serial only */ } } });
  node.wasm = instance.exports;
  node.emu = node.withBytes(enc.encode('esp32c6'), (p, n) => node.wasm.esp32sim_new(p, n, 4, 0));
  if (!node.emu) fail(`${label}: create failed`);
  node.hz = node.wasm.esp32sim_cpu_hz(node.emu);
  const rom = fs.readFileSync(romPath);
  const loads = [[0, rom], ...Object.entries(fwFiles).map(([k, f]) => [Number(k), fs.readFileSync(path.join(fwDir, f))])];
  for (const [kind, data] of loads) {
    const rc = node.withBytes(data, (p, n) => node.wasm.esp32sim_load(node.emu, kind, p, n));
    if (rc !== 0) fail(`${label}: load kind ${kind} rc=${rc}`);
  }
  if (node.wasm.esp32sim_boot(node.emu, 0) !== 0) fail(`${label}: boot failed`);
  return node;
}

function drain(node) {
  const n = node.wasm.esp32sim_out_take(node.emu);
  for (let i = 0; i < n; i++) {
    if (node.wasm.esp32sim_out_kind(node.emu, i) !== 1) continue;
    const p = node.wasm.esp32sim_out_ptr(node.emu, i), len = node.wasm.esp32sim_out_len(node.emu, i);
    let msg; try { msg = JSON.parse(dec.decode(node.mem().subarray(p, p + len))); } catch { continue; }
    if (msg.t === 'serial') node.serial += msg.data;
  }
}

// Pump every frame `from` started sending into `to` on its controller. Returns count.
function pumpCan(from, to) {
  const n = from.wasm.esp32sim_can_take(from.emu);
  for (let i = 0; i < n; i++) {
    const p = from.wasm.esp32sim_can_ptr(from.emu, i), len = from.wasm.esp32sim_can_len(from.emu, i);
    const ctrl = from.wasm.esp32sim_can_ctrl(from.emu, i);
    const id = from.wasm.esp32sim_can_id(from.emu, i);
    const flags = from.wasm.esp32sim_can_flags(from.emu, i);
    const frame = from.mem().slice(p, p + len);   // copy before the next take replaces the batch
    from.frames++;
    const rc = to.withBytes(frame, (wp, wn) => to.wasm.esp32sim_can_receive(to.emu, ctrl, wp, wn, id, flags));
    to.rc[rc] = (to.rc[rc] || 0) + 1;
  }
  return n;
}

const guestSeconds = (node) => node.wasm.esp32sim_cycles(node.emu) / node.hz;
function runSlice(node, cycles) {
  const rc = node.wasm.esp32sim_run(node.emu, cycles, Date.now());
  drain(node);
  return rc;
}
function tails(a, b) {
  const tail = (s) => s.slice(-700).replace(/\n/g, '\\n\n  ');
  return `--- node0 serial tail ---\n  ${tail(a.serial)}\n--- node1 serial tail ---\n  ${tail(b.serial)}`;
}
const has = (node, s) => node.serial.includes(s);

const node0 = await makeNode('node0');
const node1 = await makeNode('node1');

const loopbackOk = (n) => has(n, 'TWAI_LOOPBACK_OK');
const gotRequest = (n) => has(n, 'TWAI_RX id=7df');
const sentResponse = (n) => has(n, 'TWAI_OBD_RESP');
const gotResponse = (n) => has(n, 'TWAI_RX id=7e8');

// Phase 1+2: boot, loopback self-test, then OBD request/response pumped between the two.
let extInjectRc = null;
while (!(loopbackOk(node0) && loopbackOk(node1) && gotRequest(node0) && gotRequest(node1)
         && sentResponse(node0) && sentResponse(node1) && gotResponse(node0) && gotResponse(node1))) {
  if (timedOut()) fail('wall-clock cap (OBD exchange incomplete)', tails(node0, node1));
  if (guestSeconds(node0) > 60 || guestSeconds(node1) > 60) fail('guest cap (OBD exchange incomplete)', tails(node0, node1));
  let rc = runSlice(node0, 160_000); pumpCan(node0, node1);
  if (rc !== 0) fail(`node0 run rc=${rc}`, tails(node0, node1));
  rc = runSlice(node1, 160_000); pumpCan(node1, node0);
  if (rc !== 0) fail(`node1 run rc=${rc}`, tails(node0, node1));
}
console.log(`phase1/2: loopback OK on both; OBD request 0x7DF and response 0x7E8 exchanged both ways ` +
  `(frames pumped node0->${node0.frames} node1->${node1.frames}, receive rc node0=${JSON.stringify(node0.rc)} node1=${JSON.stringify(node1.rc)})`);

// Phase 3: one crafted extended-ID frame injected host-side into node1 (ctrl 0).
{
  const extFrame = Uint8Array.from([0x55, 0xaa, 0x10, 0xf1, 0, 0, 0, 0]);
  const startCycles = node1.wasm.esp32sim_cycles(node1.emu);
  while (!has(node1, 'TWAI_RX id=18daf110 ext=1')) {
    if (timedOut()) fail('wall-clock cap in phase 3 (extended frame never logged)', tails(node0, node1));
    if (node1.wasm.esp32sim_cycles(node1.emu) - startCycles > 10 * node1.hz) {
      fail(`phase 3: extended frame (rc=${extInjectRc}) not received within 10 guest-s`, tails(node0, node1));
    }
    if (extInjectRc === null || extInjectRc === 3) {
      extInjectRc = node1.withBytes(extFrame, (p, n) => node1.wasm.esp32sim_can_receive(node1.emu, 0, p, n, 0x18daf110, 1));
    }
    let rc = runSlice(node0, 160_000); pumpCan(node0, node1);
    if (rc !== 0) fail(`node0 run rc=${rc} in phase 3`, tails(node0, node1));
    rc = runSlice(node1, 160_000); pumpCan(node1, node0);
    if (rc !== 0) fail(`node1 run rc=${rc} in phase 3`, tails(node0, node1));
  }
}
console.log(`phase3: extended-ID frame 0x18daf110 injected into node1 rc=${extInjectRc}, received and logged (TWAI_RX ext=1)`);

const summary = {
  ok: true, wasm: path.relative(root, wasmPath), fwDir,
  guestSeconds: [+guestSeconds(node0).toFixed(1), +guestSeconds(node1).toFixed(1)],
  framesPumped: [node0.frames, node1.frames],
  receiveRc: { node0: node0.rc, node1: node1.rc },
  loopbackOk: [loopbackOk(node0), loopbackOk(node1)],
  obdRequestSeen: [gotRequest(node0), gotRequest(node1)],
  obdResponseSent: [sentResponse(node0), sentResponse(node1)],
  obdResponseSeen: [gotResponse(node0), gotResponse(node1)],
  extFrameRc: extInjectRc,
  wallSeconds: +((Date.now() - t0) / 1000).toFixed(1),
};
console.log('TWAI TWO-INSTANCE PROOF: OK — ' + JSON.stringify(summary));
console.log(tails(node0, node1));
