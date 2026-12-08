// Two-instance OpenThread proof over the WASM 802.15.4 ABI — no worker, no wall-clock
// pacing: two C6 emulators (two instances of the module), each running the IDF ot_cli
// Thread firmware, pumped frame-by-frame between them (`radio154_take` ->
// `radio154_receive_ch` with the drained channel) after every run slice, with the OT
// CLI driven through `esp32sim_in_text` serial messages. Exit 0 iff one node's log
// shows "Role detached -> leader", the other's shows it becoming a child ("Role
// detached -> child", or "Role child -> router" past it), and — phase 3 — a crafted
// version-2 AR frame to the leader comes back as the leader's own generated enhanced
// ACK (OpenThread's data frames are version 2006, which take the hardware plain ACK
// even on silicon; only a 2015 AR frame runs the guest generator). Anything missing —
// firmware, ROM, a stale module without the channel exports, a synthesised ACK where
// the guest's belonged — is a loud exit 2, never a silent pass.
//
//   node wasm/openhw-probe/thread-two-instance-proof.mjs
//
// Env: THREAD_OT_DIR (default /tmp/opencode/thread-proof/ot_cli/build),
// ESP32SIM_ROM_DIR (default <repo>/web/wasm/fw), ESP32SIM_WASM (default
// <repo>/web/wasm/esp32sim.wasm, from tools/wasm-build.sh),
// THREAD_PROOF_TIMEOUT_S (wall-clock cap, default 600).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const enc = new TextEncoder(), dec = new TextDecoder();
const wallCapMs = Number(process.env.THREAD_PROOF_TIMEOUT_S || 600) * 1000;
const t0 = Date.now();
const timedOut = () => Date.now() - t0 > wallCapMs;
function fail(msg, extra = '') {
  console.log(`THREAD TWO-INSTANCE PROOF: FAIL (exit 2) — ${msg}${extra ? '\n' + extra : ''}`);
  process.exit(2);
}

// The fixed dataset of the native two-node harness (IDF ot_cli README sample), so both
// nodes join the partition the leader forms.
const DATASET = '0e080000000000010000000300001835060004001fffe00208fe7bb701f5f1125d0708fd75cbde7c6647bd0510b3914792d44f45b6c7d76eb9306eec94030f4f70656e5468726561642d35383332010258320410e35c581af5029b054fc904a24c2b27700c0402a0fff8';
const scriptFor = () => [
  [2, `ot dataset set active ${DATASET}`],
  [4, 'ot ifconfig up'],
  [5, 'ot thread start'],
];

const otDir = process.env.THREAD_OT_DIR || '/tmp/opencode/thread-proof/ot_cli/build';
const fwFiles = { 1: 'bootloader/bootloader.bin', 2: 'partition_table/partition-table.bin', 3: 'esp_ot_cli.bin' };
for (const f of Object.values(fwFiles)) {
  if (!fs.existsSync(path.join(otDir, f))) fail(`OpenThread firmware absent: ${path.join(otDir, f)} not found (set THREAD_OT_DIR)`);
}
const romDir = process.env.ESP32SIM_ROM_DIR || path.join(root, 'web/wasm/fw');
const romPath = path.join(romDir, 'esp32c6_rev0_rom.elf');
if (!fs.existsSync(romPath)) fail(`C6 mask ROM absent: ${romPath} not found (set ESP32SIM_ROM_DIR)`);
const wasmPath = process.env.ESP32SIM_WASM || path.join(root, 'web/wasm/esp32sim.wasm');
if (!fs.existsSync(wasmPath)) fail(`WASM module absent: ${wasmPath} not found (run tools/wasm-build.sh)`);
const wasmBytes = fs.readFileSync(wasmPath);
const exports = WebAssembly.Module.exports(new WebAssembly.Module(wasmBytes)).map((e) => e.name);
for (const name of ['esp32sim_radio154_receive_ch', 'esp32sim_radio154_chan', 'esp32sim_radio154_set_pending']) {
  if (!exports.includes(name)) fail(`WASM module ${wasmPath} does not export ${name}: rebuild with tools/wasm-build.sh`);
}

// One C6 emulator: its own module instance, serial log, and CLI script by guest cycles.
async function makeNode(label, mac) {
  const node = { label, wasm: null, emu: 0, serial: '', logs: [], script: scriptFor(), sent: 0, hz: 160e6, frames: 0, guestAcks: 0, rc: {} };
  const jit = createJitHost(() => node.wasm);
  const mem = () => new Uint8Array(node.wasm.memory.buffer);
  node.mem = mem;
  node.withBytes = (buf, f) => { const p = node.wasm.esp32sim_alloc(Math.max(buf.length, 1)); try { mem().set(buf, p); return f(p, buf.length); } finally { node.wasm.esp32sim_free(p, Math.max(buf.length, 1)); } };
  const { instance } = await WebAssembly.instantiate(wasmBytes, { env: { ...jit.imports, host_log: (p, n) => node.logs.push(dec.decode(mem().subarray(p, p + n))) } });
  node.wasm = instance.exports;
  node.emu = node.withBytes(enc.encode('esp32c6'), (p, n) => node.wasm.esp32sim_new(p, n, 4, 0));
  if (!node.emu) fail(`${label}: create failed`, node.logs.join('\n'));
  node.hz = node.wasm.esp32sim_cpu_hz(node.emu);
  if (node.wasm.esp32sim_set_mac) {
    const rc = node.withBytes(Uint8Array.from(mac), (p, n) => node.wasm.esp32sim_set_mac(node.emu, p, n));
    if (rc !== 0) console.log(`${label}: esp32sim_set_mac rc=${rc} (continuing on the default MAC)`);
  }
  const rom = fs.readFileSync(romPath);
  const loads = [[0, rom], ...Object.entries(fwFiles).map(([k, f]) => [Number(k), fs.readFileSync(path.join(otDir, f))])];
  for (const [kind, data] of loads) {
    const rc = node.withBytes(data, (p, n) => node.wasm.esp32sim_load(node.emu, kind, p, n));
    if (rc !== 0) fail(`${label}: load kind ${kind} rc=${rc}`, node.logs.join('\n'));
  }
  if (node.wasm.esp32sim_boot(node.emu, 0) !== 0) fail(`${label}: boot failed`, node.logs.join('\n'));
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

function injectDue(node) {
  const now = node.wasm.esp32sim_cycles(node.emu);
  while (node.sent < node.script.length && now >= node.script[node.sent][0] * node.hz) {
    const line = node.script[node.sent][1];
    const msg = JSON.stringify({ t: 'serial', src: 'uart0', line });
    node.withBytes(enc.encode(msg), (p, n) => node.wasm.esp32sim_in_text(node.emu, p, n));
    node.sent++;
  }
}

// Pump every frame `from` started (guest TX + ACKs, guest-generated enhacks included)
// into `to` on its own channel. Returns the pumped count; `to` null just drains.
function pump(from, to, onFrame) {
  const n = from.wasm.esp32sim_radio154_take(from.emu);
  for (let i = 0; i < n; i++) {
    const p = from.wasm.esp32sim_radio154_ptr(from.emu, i), len = from.wasm.esp32sim_radio154_len(from.emu, i);
    const ch = from.wasm.esp32sim_radio154_chan(from.emu, i);
    const frame = from.mem().slice(p, p + len);   // copy before the next take replaces the batch
    from.frames++;
    if ((frame[0] & 7) === 2 && frame.length > 5) from.guestAcks++;   // an ACK longer than the synthesised one
    if (onFrame) onFrame(from, frame, ch);
    if (to) {
      const rc = to.withBytes(frame, (wp, wn) => to.wasm.esp32sim_radio154_receive_ch(to.emu, wp, wn, -65, 255, ch));
      to.rc[rc] = (to.rc[rc] || 0) + 1;
    }
  }
  return n;
}

const isLeader = (s) => s.includes('Role detached -> leader');
const isChild = (s) => s.includes('Role detached -> child') || s.includes('Role child -> router');
const guestSeconds = (node) => node.wasm.esp32sim_cycles(node.emu) / node.hz;
function roles(a, b) {
  return (isLeader(a.serial) && isChild(b.serial)) || (isLeader(b.serial) && isChild(a.serial));
}
function runSlice(node, cycles) {
  injectDue(node);
  const rc = node.wasm.esp32sim_run(node.emu, cycles, Date.now());
  drain(node);
  return rc;
}
function report(a, b, phase) {
  console.log(`[${phase}] wall ${(Date.now() - t0) / 1000 | 0}s guest ${guestSeconds(a).toFixed(1)}s/${b ? guestSeconds(b).toFixed(1) : '-'}s ` +
    `frames ${a.frames}${b ? '+' + b.frames : ''} guestEnhAck ${a.guestAcks}${b ? '+' + b.guestAcks : ''} ` +
    `leader=${a ? isLeader(a.serial) : '?'}/${b ? isLeader(b.serial) : '?'} child=${a ? isChild(a.serial) : '?'}/${b ? isChild(b.serial) : '?'}`);
}
function tails(a, b) {
  const tail = (s) => s.slice(-700).replace(/\n/g, '\\n\n  ');
  return `--- node0 serial tail ---\n  ${tail(a.serial)}\n--- node1 serial tail ---\n  ${b ? tail(b.serial) : '(not booted)'}`;
}

const node0 = await makeNode('node0', [0x02, 0, 0, 0, 0, 1]);

// Phase 1: node0 alone, until it forms the network as leader.
let lastReport = 0;
while (!isLeader(node0.serial)) {
  if (timedOut()) fail('wall-clock cap in phase 1 (node0 never became leader)', tails(node0, null));
  if (guestSeconds(node0) > 120) fail(`node0 guest cap in phase 1 (never became leader at ${guestSeconds(node0).toFixed(0)}s)`, tails(node0, null));
  const rc = runSlice(node0, 1_600_000);
  pump(node0, null);
  if (rc !== 0) fail(`node0 run rc=${rc} in phase 1`, tails(node0, null));
  if (guestSeconds(node0) - lastReport >= 5) { lastReport = guestSeconds(node0); report(node0, null, 'phase1'); }
}
report(node0, null, 'phase1 leader');

// Phase 2: boot node1 and pump between the two after every 1 ms slice (the sender's
// 1728 µs hardware ACK timeout only ticks while it runs, and it is pumped before it
// runs again, so a slice never outruns the ACK it is waiting for).
const node1 = await makeNode('node1', [0x02, 0, 0, 0, 0, 2]);
lastReport = 0;
while (!roles(node0, node1)) {
  if (timedOut()) fail('wall-clock cap in phase 2 (no leader+child pair)', tails(node0, node1));
  if (guestSeconds(node1) > 150) fail(`node1 guest cap in phase 2 (never became a child at ${guestSeconds(node1).toFixed(0)}s)`, tails(node0, node1));
  let rc = runSlice(node0, 160_000); pump(node0, node1);
  if (rc !== 0) fail(`node0 run rc=${rc} in phase 2`, tails(node0, node1));
  if (roles(node0, node1)) break;
  rc = runSlice(node1, 160_000); pump(node1, node0);
  if (rc !== 0) fail(`node1 run rc=${rc} in phase 2`, tails(node0, node1));
  if (guestSeconds(node1) - lastReport >= 5) { lastReport = guestSeconds(node1); report(node0, node1, 'phase2'); }
}

// Phase 3: the guest's own enhanced ACK. OT-to-OT frames are version 2006, so attach
// above only ever exercised plain ACKs. Inject a version-2 AR data frame (PAN
// compression, short dst = the leader's RLOC16, short src 0x1234) and require the
// leader's pumped answer to be its generated enhanced ACK for our sequence number —
// addressed, IE-carrying, longer than any synthesised ACK — not the fallback.
const leader = isLeader(node0.serial) ? node0 : node1;
const other = leader === node0 ? node1 : node0;
const rloc = [...leader.serial.matchAll(/RLOC16 [0-9a-f]+ -> ([0-9a-f]+)/g)].at(-1)?.[1];
if (!rloc) fail('phase 3: no RLOC16 in the leader log to address the v2 frame to', tails(node0, node1));
const leaderShort = parseInt(rloc, 16);
const SEQ = 0x77;
// FCF 0xaa61: data + AR + PAN compression, short/short addressing, version 2, DSN present.
// 2015 PAN rules (`esp_ieee802154_frame.c`, IDF 5.5.4): with short source + compression the
// destination PAN ID is on the air (0xffff passes any node's filter), the source PAN is not.
const probe = Uint8Array.from([0x61, 0xaa, SEQ, 0xff, 0xff, leaderShort & 0xff, leaderShort >> 8, 0x34, 0x12, 0x00]);
let probeRc = null, synthAcks = 0, guestAck = null;
{
  const startCycles = leader.wasm.esp32sim_cycles(leader.emu);
  let tries = 0, chIdx = 0;
  // the fixed dataset's channel-page TLV says channel 24; 15/11 stay as fallbacks
  const probeChannels = [24, 15, 11];
  while (!guestAck) {
    if (timedOut()) fail('wall-clock cap in phase 3 (guest enhack never observed)', tails(node0, node1));
    if (leader.wasm.esp32sim_cycles(leader.emu) - startCycles > 20 * leader.hz) {
      fail(`phase 3: no guest enhanced ACK within 20 guest-s (probe rc=${probeRc}, tries=${tries}, synthAcks=${synthAcks})`, tails(node0, node1));
    }
    if (probeRc === null || probeRc === 3 || probeRc === 4) {
      if (probeRc === 4) chIdx = (chIdx + 1) % probeChannels.length;
      probeRc = leader.withBytes(probe, (p, n) => leader.wasm.esp32sim_radio154_receive_ch(leader.emu, p, n, -65, 255, probeChannels[chIdx]));
      tries++;
    }
    let rc = runSlice(node0, 160_000);
    pump(node0, node1, (from, f) => { if (from === leader && (f[0] & 7) === 2 && f[2] === SEQ) { if (f.length > 5) guestAck = f; else synthAcks++; } });
    if (rc !== 0) fail(`node0 run rc=${rc} in phase 3`, tails(node0, node1));
    if (guestAck) break;
    rc = runSlice(node1, 160_000);
    pump(node1, node0, (from, f) => { if (from === leader && (f[0] & 7) === 2 && f[2] === SEQ) { if (f.length > 5) guestAck = f; else synthAcks++; } });
    if (rc !== 0) fail(`node1 run rc=${rc} in phase 3`, tails(node0, node1));
  }
}
console.log(`phase3: v2 AR probe to leader short ${rloc} rc=${probeRc} -> guest enhanced ACK ${guestAck.length} bytes ` +
  `[${[...guestAck].map((b) => b.toString(16).padStart(2, '0')).join(' ')}] (synth fallbacks seen: ${synthAcks})`);

const summary = {
  ok: true, wasm: path.relative(root, wasmPath), otDir,
  guestSeconds: [+guestSeconds(node0).toFixed(1), +guestSeconds(node1).toFixed(1)],
  framesPumped: [node0.frames, node1.frames],
  guestGeneratedEnhAcks: [node0.guestAcks, node1.guestAcks],
  guestEnhAckProbe: { leaderShort: rloc, rc: probeRc, ackHex: [...guestAck].map((b) => b.toString(16).padStart(2, '0')).join('') },
  receiveRc: { node0: node0.rc, node1: node1.rc },
  leader: [isLeader(node0.serial), isLeader(node1.serial)],
  child: [isChild(node0.serial), isChild(node1.serial)],
  wallSeconds: +((Date.now() - t0) / 1000).toFixed(1),
};
console.log('THREAD TWO-INSTANCE PROOF: OK — ' + JSON.stringify(summary));
void other;
console.log(tails(node0, node1));
