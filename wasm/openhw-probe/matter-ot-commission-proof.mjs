// OT-commissioning proof over the WASM 802.15.4 ABI — the Thread commissioning
// leg of a Matter-style join, honestly labelled: this is OpenThread's own
// Commissioner/Joiner protocol (DTLS with a PSKd, operational dataset handed to
// the Joiner), NOT Matter (no PASE/CASE, no chip-tool — no esp-matter or
// connectedhomeip SDK is present on this machine; see docs/wasm.md).
//
// Two C6 emulators (two instances of the module), each running the IDF ot_cli
// Thread firmware built WITH CONFIG_OPENTHREAD_COMMISSIONER=y and
// CONFIG_OPENTHREAD_JOINER=y, pumped frame-by-frame between them
// (`radio154_take` -> `radio154_receive_ch` on the drained channel) after every
// 1 ms run slice, with the OT CLI driven through `esp32sim_in_text` serial.
//
// Flow: node0 forms a network (`dataset init new`, channel pinned, commit,
// thread start) and becomes Leader; node1 boots detached and reports its
// `eui64`; node0 starts the Commissioner and adds that EUI-64 with PSKd
// J01NME; node1 runs `joiner start J01NME` and must print "Join success" (it
// receives the operational dataset over the DTLS commissioning session — no
// dataset is ever injected into node1 by the host); node1 then `thread
// start`s and must attach as child/router of node0's partition. Finally, over
// mesh-local IPv6 only: node0 pings node1's ML-EID (ICMPv6 echo replies from
// the commissioner log), node0 UDP-sends a text payload to node1's
// ML-EID:12345 (received line on node1), and node1 UDP-replies to node0's
// ML-EID at the peer port parsed from that received line (received line on
// node0) — a guest-to-guest IPv6 UDP echo.
//
// Exit 0 iff every stage below is observed in the guests' own serial logs.
// Anything missing — firmware without commissioner/joiner, no "Join success",
// a joiner that forms its own partition, no ping reply, either UDP leg — is a
// loud exit 2 with serial tails, never a silent pass.
//
// Status (2026-12-10, fix/ot-attach on md b75ae3e9): all five phases pass
// end-to-end. Phase 4 once stalled deterministically (joiner detached through
// every attach attempt, Child ID Response ACKed at MAC but never processed):
// the radio model's TX-security nonce address was byte-reversed — it read
// SECURITY_ADDR0/1 little-endian in order, but the hardware nonce takes the
// words big-endian, ADDR1 first, which is the reverse of the byte array the
// IDF LL setters pack (OT core hands the platform the extended address
// already reversed; OT's RX nonce builder reverses the on-air source back).
// Every mode-1 secured frame therefore failed OT's software MIC check
// (`ProcessReceiveSecurity` → `kErrorSecurity`) while mode-0 (software-
// encrypted) and unsecured frames passed, which is why the fixed-dataset
// attach never showed it. See esp32c6/src/radio.rs `apply_tx_security`.
// Two script bugs hid behind that fix: the ping interval argument is in
// seconds ("1000" scheduled seq2 1000 guest-seconds out; "1" is 1 s), and
// the ML-EID parser accepted a six-group fragment of the doubled serial
// interleave as an address. The script exits 2 loudly at any phase cap —
// it does not fake a pass.
//
//   node wasm/openhw-probe/matter-ot-commission-proof.mjs
//
// Firmware (outside the repo, ~1.2 MB app; not committed):
//   cp -a $HOME/esp-idf-v5.5.4/examples/openthread/ot_cli /tmp/opencode/thread-proof/ot_cli
//   printf '\nCONFIG_OPENTHREAD_COMMISSIONER=y\nCONFIG_OPENTHREAD_JOINER=y\n' \
//     >> /tmp/opencode/thread-proof/ot_cli/sdkconfig.defaults
//   export IDF_TOOLS_PATH=$HOME/.espressif-mpy
//   . $HOME/esp-idf-v5.5.4/export.sh
//   cd /tmp/opencode/thread-proof/ot_cli && idf.py set-target esp32c6 build
//
// Env: THREAD_OT_DIR (default /tmp/opencode/thread-proof/ot_cli/build),
// ESP32SIM_ROM_DIR (default <repo>/web/wasm/fw), ESP32SIM_WASM (default
// <repo>/web/wasm/esp32sim.wasm, from tools/wasm-build.sh),
// MATTER_OT_TIMEOUT_S (wall-clock cap, default 900),
// MATTER_OT_DUMP (optional file prefix; full serial logs are written to
// <prefix>-node0.log / <prefix>-node1.log on finish or failure).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const enc = new TextEncoder(), dec = new TextDecoder();
const wallCapMs = Number(process.env.MATTER_OT_TIMEOUT_S || 900) * 1000;
const t0 = Date.now();
const timedOut = () => Date.now() - t0 > wallCapMs;
const dumpPrefix = process.env.MATTER_OT_DUMP || '';

const SLICE_CYCLES = Number(process.env.MATTER_OT_SLICE_CYCLES || 16_000);
const PSKD = 'J01NME';
const UDP_PORT = 12345;
const UDP_HELLO = 'matter-ot-hello';
const UDP_ACK = 'matter-ot-ack';

let nodesForDump = [];
function dumpLogs() {
  if (!dumpPrefix || nodesForDump.length < 2) return;
  for (const n of nodesForDump) {
    if (!n) continue;
    try { fs.writeFileSync(`${dumpPrefix}-${n.label}.log`, n.serial); } catch { /* best effort */ }
  }
}
function fail(msg, extra = '') {
  console.log(`MATTER-OT COMMISSION PROOF: FAIL (exit 2) — ${msg}${extra ? '\n' + extra : ''}`);
  dumpLogs();
  process.exit(2);
}

const otDir = process.env.THREAD_OT_DIR || '/tmp/opencode/thread-proof/ot_cli/build';
const fwFiles = { 1: 'bootloader/bootloader.bin', 2: 'partition_table/partition-table.bin', 3: 'esp_ot_cli.bin' };
for (const f of Object.values(fwFiles)) {
  if (!fs.existsSync(path.join(otDir, f))) fail(`OpenThread firmware absent: ${path.join(otDir, f)} not found (set THREAD_OT_DIR; build per the header comment)`);
}
const romDir = process.env.ESP32SIM_ROM_DIR || path.join(root, 'web/wasm/fw');
const romPath = path.join(romDir, 'esp32c6_rev0_rom.elf');
if (!fs.existsSync(romPath)) fail(`C6 mask ROM absent: ${romPath} not found (set ESP32SIM_ROM_DIR)`);
const wasmPath = process.env.ESP32SIM_WASM || path.join(root, 'web/wasm/esp32sim.wasm');
if (!fs.existsSync(wasmPath)) fail(`WASM module absent: ${wasmPath} not found (run tools/wasm-build.sh)`);
const wasmBytes = fs.readFileSync(wasmPath);
const exportsList = WebAssembly.Module.exports(new WebAssembly.Module(wasmBytes)).map((e) => e.name);
for (const name of ['esp32sim_radio154_receive_ch', 'esp32sim_radio154_chan', 'esp32sim_radio154_set_pending']) {
  if (!exportsList.includes(name)) fail(`WASM module ${wasmPath} does not export ${name}: rebuild with tools/wasm-build.sh`);
}

// One C6 emulator: its own module instance, serial log, guest-cycle script.
async function makeNode(label, mac) {
  const node = { label, wasm: null, emu: 0, serial: '', logs: [], script: [], sent: 0, hz: 160e6, frames: 0, rc: {} };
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

function sendLine(node, line) {
  const msg = JSON.stringify({ t: 'serial', src: 'uart0', line });
  node.withBytes(enc.encode(msg), (p, n) => node.wasm.esp32sim_in_text(node.emu, p, n));
  console.log(`[${node.label} guest ${guestSeconds(node).toFixed(1)}s] > ${line}`);
}

// Timed script entries: [guestSeconds, line]. Dynamic steps are driven by the
// phase loops below via sendLine() once their marker appears in serial.
function injectDue(node) {
  const now = node.wasm.esp32sim_cycles(node.emu);
  while (node.sent < node.script.length && now >= node.script[node.sent][0] * node.hz) {
    sendLine(node, node.script[node.sent][1]);
    node.sent++;
  }
}

let traceOn = false;   // set at phase 4 when MATTER_OT_TRACE=1
function pump(from, to) {
  const n = from.wasm.esp32sim_radio154_take(from.emu);
  for (let i = 0; i < n; i++) {
    const p = from.wasm.esp32sim_radio154_ptr(from.emu, i), len = from.wasm.esp32sim_radio154_len(from.emu, i);
    const ch = from.wasm.esp32sim_radio154_chan(from.emu, i);
    const frame = from.mem().slice(p, p + len);   // copy before the next take replaces the batch
    from.frames++;
    if (to) {
      const rc = to.withBytes(frame, (wp, wn) => to.wasm.esp32sim_radio154_receive_ch(to.emu, wp, wn, -65, 255, ch));
      to.rc[rc] = (to.rc[rc] || 0) + 1;
      if (traceOn) console.log(`[trace] ${from.label}->${to.label} ch=${ch} len=${len} type=${frame[0] & 7} seq=${len > 2 ? frame[2] : '-'} rc=${rc} guest=${guestSeconds(from).toFixed(2)}s hex=${[...frame.slice(0, Number(process.env.MATTER_OT_TRACE_HEX || 40))].map((b) => b.toString(16).padStart(2, '0')).join('')}`);
    }
  }
  return n;
}

const guestSeconds = (node) => node.wasm.esp32sim_cycles(node.emu) / node.hz;
const isLeader = (s) => s.includes('Role detached -> leader');
const isChild = (s) => s.includes('Role detached -> child') || s.includes('Role child -> router');
function runSlice(node, cycles) {
  injectDue(node);
  const rc = node.wasm.esp32sim_run(node.emu, cycles, Date.now());
  drain(node);
  return rc;
}
// Alternate guest slices between the two nodes, pumping after each, until
// `done()` holds. `phase`/`capGuestSec` bound the wait; on cap, fail loud.
//
// Slice size matters: with 1 ms slices (as in thread-two-instance-proof.mjs)
// the attach exchange deterministically fails — trace (MATTER_OT_TRACE=1)
// shows every hardware ACK for the Child ID Request/Response pair delivered
// with rc=3 after the sender's 1728 µs ACK window expired, because injection
// quantization (up to one slice) plus delivery quantization (up to one slice)
// exceeds the turnaround budget for those frame sizes; both MACs retry until
// the attach backoff loop stalls forever in `detached`. Default slice is
// 0.1 ms (MATTER_OT_SLICE_CYCLES): host quantization ≪ the ACK budget and
// ACKs land in-window (verified in trace). The commissioned attach then
// completes on the first attempt (see the header status note for the
// TX-security nonce-order bug that once stalled it after the ACKs landed).
function pumpUntil(a, b, done, { phase, capGuestSec, capNode, onTick } = {}) {
  let lastReport = guestSeconds(capNode || a);
  while (!done()) {
    if (timedOut()) fail(`wall-clock cap in ${phase}`, tails(a, b));
    if (capGuestSec && guestSeconds(capNode || a) > capGuestSec) fail(`guest cap in ${phase} (>${capGuestSec}s on ${(capNode || a).label})`, tails(a, b));
    if (onTick) onTick();
    let rc = runSlice(a, SLICE_CYCLES); pump(a, b);
    if (rc !== 0) fail(`${a.label} run rc=${rc} in ${phase}`, tails(a, b));
    if (done()) break;
    if (b) {
      rc = runSlice(b, SLICE_CYCLES); pump(b, a);
      if (rc !== 0) fail(`${b.label} run rc=${rc} in ${phase}`, tails(a, b));
    }
    if (guestSeconds(a) - lastReport >= 10) {
      lastReport = guestSeconds(a);
      console.log(`[${phase}] wall ${(Date.now() - t0) / 1000 | 0}s guest ${guestSeconds(a).toFixed(1)}s/${b ? guestSeconds(b).toFixed(1) : '-'}s frames ${a.frames}${b ? '+' + b.frames : ''}`);
      dumpLogs();   // keep dumps fresh so an interrupted run still leaves serials
    }
  }
}

// Exactly eight groups: `ot ipaddr` prints full uncompressed addresses, and
// the looser match once accepted a six-group fragment spanning the interleave
// of two serial copies ("fd4e:…:0:fffd") as node0's ML-EID — the UDP ack leg
// then sent to a nonexistent address. A full match exists in the second copy.
const IPV6_RE = /[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){7}/gi;
function meshLocalEid(segment) {
  // ML-EID: mesh-local unicast, not link-local, not an RLOC/locator (…:ff:fe00:…).
  for (const m of segment.matchAll(IPV6_RE)) {
    const a = m[0].toLowerCase();
    if (a.split(':').length !== 8) continue;
    if (a.startsWith('fe80') || a.includes(':ff:fe00:') || a.endsWith(':fc00')) continue;
    if (!/^fd[0-9a-f]{2}:/.test(a)) continue;
    return a;
  }
  return null;
}
const prefixOf = (a) => a.split(':').slice(0, 4).join(':');

// Query `ot ipaddr` on a node and return its ML-EID once it prints. The other
// node (if any) keeps being pumped so in-flight traffic is not starved.
function queryMleid(a, b, node, phase, capGuestSec) {
  const startLen = node.serial.length;
  sendLine(node, 'ot ipaddr');
  let mle = null;
  pumpUntil(a, b, () => {
    const seg = node.serial.slice(startLen);
    const doneIdx = seg.indexOf('Done');
    if (doneIdx >= 0) { mle = meshLocalEid(seg.slice(0, doneIdx)); return !!mle; }
    return false;
  }, { phase, capGuestSec, capNode: node });
  return mle;
}

function tails(a, b) {
  const tail = (s) => s.slice(-2500).replace(/\r/g, '').replace(/\n/g, '\\n\n  ');
  return `--- ${a.label} serial tail ---\n  ${tail(a.serial)}\n--- ${b ? b.label : 'node1'} serial tail ---\n  ${b ? tail(b.serial) : '(not booted)'}`;
}

// --- Phase 1: node0 forms the network as Leader (commissioner-capable FTD). ---
const node0 = await makeNode('node0', [0x02, 0, 0, 0, 0, 1]);
nodesForDump = [node0, null];
node0.script = [
  [2, 'ot dataset init new'],
  // Pin the operational channel to 15: `dataset init new` picks a random
  // channel, and the radio's synthetic energy scene holds the Wi-Fi-overlapping
  // 802.15.4 channels (11-14, 16-19, 21-24) tens of dB above the -93 dBm floor,
  // which keeps energy-based CCA busy and aborts every MLE advertisement and
  // commissioning discovery transmission on those channels (observed: all
  // ChannelAccessFailure, "Join failed [NotFound]"). Channel 15 sits on the floor.
  [3, 'ot dataset channel 15'],
  [4, 'ot dataset commit active'],
  [5, 'ot ifconfig up'],
  [6, 'ot thread start'],
];
if (process.env.MATTER_OT_DEBUG_LOG) node0.script.unshift([1, 'ot log level 5']);
pumpUntil(node0, null, () => isLeader(node0.serial), { phase: 'phase1-leader', capGuestSec: 120, capNode: node0 });
console.log(`[phase1] node0 leader at guest ${guestSeconds(node0).toFixed(1)}s`);

// --- Phase 2: boot node1 detached; learn its EUI-64 (the joiner identity). ---
const node1 = await makeNode('node1', [0x02, 0, 0, 0, 0, 2]);
nodesForDump = [node0, node1];
node1.script = [
  [2, 'ot ifconfig up'],
  [3, 'ot eui64'],
];
if (process.env.MATTER_OT_DEBUG_LOG) node1.script.unshift([1, 'ot log level 5']);
let joinerEui64 = null, eui64Source = 'wildcard';
{
  const startLen = node1.serial.length;
  pumpUntil(node0, node1, () => {
    const seg = node1.serial.slice(startLen);
    const m = seg.match(/\b([0-9a-f]{16})\b/i);
    if (m) { joinerEui64 = m[1].toLowerCase(); return true; }
    return guestSeconds(node1) > 20;   // give up on EUI-64, fall back below
  }, { phase: 'phase2-eui64', capGuestSec: 60, capNode: node1 });
  if (joinerEui64) { eui64Source = 'eui64'; }
  else { console.log('[phase2] no EUI-64 parsed from node1 serial; commissioning with wildcard joiner entry'); }
}
console.log(`[phase2] joiner identity: ${joinerEui64 || '*'} (via ${eui64Source})`);

// --- Phase 3: Commissioner on node0, joiner entry, then node1 joins. ---
sendLine(node0, 'ot commissioner start');
pumpUntil(node0, node1, () => node0.serial.includes('Commissioner: active'), { phase: 'phase3-commissioner-active', capGuestSec: 90, capNode: node0 });
console.log('[phase3] commissioner active');
sendLine(node0, `ot commissioner joiner add ${joinerEui64 || '*'} ${PSKD}`);
// MLE Announce on all Thread channels: the joiner discovers the commissioner
// network from these while scanning. Sent now and repeated while joining —
// a single discovery scan that misses the window ends in "Join failed
// [NotFound]" after ~20 guest-s, so a failed attempt is retried (the joiner
// entry on the commissioner outlives individual attempts).
const announce = () => sendLine(node0, 'ot commissioner announce 0x07fff800 3 32 ff02:0:0:0:0:0:0:1');
announce();
sendLine(node1, `ot joiner start ${PSKD}`);

let lastAnnounce = guestSeconds(node0);
let joinFailuresSeen = 0;
let joinSuccess = false;
pumpUntil(node0, node1, () => {
  if (node1.serial.includes('Join success')) { joinSuccess = true; return true; }
  const failures = (node1.serial.match(/Join failed/g) || []).length;
  if (failures > joinFailuresSeen) {
    joinFailuresSeen = failures;
    console.log(`[phase3] join attempt failed (${failures}); retrying (announce + joiner start)`);
    announce();
    lastAnnounce = guestSeconds(node0);
    sendLine(node1, `ot joiner start ${PSKD}`);
  }
  if (guestSeconds(node0) - lastAnnounce >= 10) {
    lastAnnounce = guestSeconds(node0);
    announce();
  }
  return false;
}, { phase: 'phase3-join', capGuestSec: 600, capNode: node1 });
if (!joinSuccess) fail('phase3: no "Join success" on node1', tails(node0, node1));
console.log(`[phase3] node1 "Join success" at guest ${guestSeconds(node1).toFixed(1)}s (no dataset injected by host)`);

// --- Phase 4: joiner starts Thread with the commissioned dataset, attaches. ---
// Attach can take a while (MLE backoff, possible partition merge if node1
// briefly leads its own partition with the same commissioned dataset), so
// poll `ot state` periodically and report the guests' own answers. The hard
// proof that both guests ended in ONE network is phase 5 (shared mesh-local
// prefix + ping/UDP replies), not the role lines alone.
// Stop the Commissioner before the joiner attaches. Observed failure without
// this: the leader keeps retransmitting DTLS session traffic to the (now
// joined) node; the remaining guest task load delays its MLE answers, and its
// Child ID Responses arrive while node1's radio is in Tx/RxAck retry state —
// dropped with NoAck on every attach attempt, "Role detached" forever. The
// commissioning session is over at "Join success"; a commissioner that has
// finished its joiner may legitimately stop (a border router keeps its role,
// but nothing in the attach depends on it — phase 5 re-proves the network).
if (process.env.MATTER_OT_TRACE) traceOn = true;
if (process.env.MATTER_OT_STOP_COMMISSIONER !== '0') {
  sendLine(node0, 'ot commissioner stop');
  const t = guestSeconds(node0);
  pumpUntil(node0, node1, () => guestSeconds(node0) > t + 3, { phase: 'phase4-settle', capGuestSec: t + 60, capNode: node0 });
}
// Optional diagnostic (env-gated, off by default): restart the leader's
// Thread interface so its neighbor table is cleared before the joiner
// attaches. This was once tried against the phase-4 stall: the leader's
// neighbor entry for the joiner (created during the DTLS commissioning
// session) is already authenticated, so its Child ID Response goes out
// MAC-secured (security level 5, encrypted, fragmented) where a
// fixed-dataset attach sends it unsecured in one frame — and that secured
// response was indeed the failing frame. The cause turned out to be the
// radio model's TX-security nonce address byte order (see the header
// status note), not the neighbor state: with the model fixed, no restart
// is needed and the secured, fragmented response attaches on attempt 1.
if (process.env.MATTER_OT_LEADER_RESTART === '1') {
  const leaderLines = () => (node0.serial.match(/Role detached -> leader/g) || []).length;
  const before = leaderLines();
  sendLine(node0, 'ot thread stop');
  {
    const t = guestSeconds(node0);
    pumpUntil(node0, node1, () => guestSeconds(node0) > t + 2, { phase: 'phase4-leader-stop', capGuestSec: t + 30, capNode: node0 });
  }
  sendLine(node0, 'ot thread start');
  pumpUntil(node0, node1, () => leaderLines() > before, { phase: 'phase4-leader-restart', capGuestSec: guestSeconds(node0) + 120, capNode: node0 });
  console.log('[phase4] leader restarted (neighbor table cleared) before joiner attach');
}
// Diagnostic (also useful evidence): both ends' active datasets after
// commissioning — the joiner's must be the commissioner's, received over DTLS.
for (const n of [node0, node1]) {
  const startLen = n.serial.length;
  sendLine(n, 'ot dataset active');
  pumpUntil(node0, node1, () => n.serial.slice(startLen).includes('Done'), { phase: 'phase4-dataset-dump', capGuestSec: guestSeconds(n) + 30, capNode: n });
  const seg = n.serial.slice(startLen).replace(/\r/g, '').split('Done')[0];
  const fields = [...seg.matchAll(/(Active Timestamp|Channel|Channel Mask|Ext PAN ID|Mesh Local Prefix|Network Key|Network Name|PAN ID|PSKc|Security Policy):\s*([^\n]+)/g)]
    .map((m) => `${m[1]}: ${m[2].trim()}`);
  console.log(`[phase4] ${n.label} dataset active:\n  ${[...new Set(fields)].join('\n  ')}`);
}
sendLine(node1, 'ot thread start');
let lastStateQuery = guestSeconds(node1);
let stateQueryStartLen = -1;
pumpUntil(node0, node1, () => {
  if (isChild(node1.serial)) return true;
  if (stateQueryStartLen >= 0) {
    const seg = node1.serial.slice(stateQueryStartLen);
    const doneIdx = seg.indexOf('Done');
    if (doneIdx >= 0) {
      const role = seg.slice(0, doneIdx).replace(/\r/g, '').split('\n').map((s) => s.trim()).filter((s) => /^(leader|router|child|detached|disabled)$/.test(s)).at(-1);
      console.log(`[phase4] node1 state poll -> ${role || '(unparsed)'} at guest ${guestSeconds(node1).toFixed(1)}s leaderSeen=${isLeader(node1.serial)} rc0=${JSON.stringify(node0.rc)} rc1=${JSON.stringify(node1.rc)}`);
      stateQueryStartLen = -1;
    }
  }
  if (stateQueryStartLen < 0 && guestSeconds(node1) - lastStateQuery >= 20) {
    lastStateQuery = guestSeconds(node1);
    stateQueryStartLen = node1.serial.length;
    sendLine(node1, 'ot state');
  }
  return false;
}, { phase: 'phase4-attach', capGuestSec: 120, capNode: node1 });
console.log(`[phase4] node1 attached (child/router) at guest ${guestSeconds(node1).toFixed(1)}s; node0 leader in log: ${isLeader(node0.serial)}; node1 leader ever in log: ${isLeader(node1.serial)} (merge is fine, phase 5 decides)`);

// --- Phase 5: mesh-local IPv6 — ping from the commissioner, then UDP echo. ---
const mle0 = queryMleid(node0, node1, node0, 'phase5-ipaddr-node0', 60);
const mle1 = queryMleid(node0, node1, node1, 'phase5-ipaddr-node1', 60);
console.log(`[phase5] ML-EID node0=${mle0} node1=${mle1}`);
if (!mle0 || !mle1) fail(`phase5: could not parse ML-EIDs (node0=${mle0} node1=${mle1})`, tails(node0, node1));
if (prefixOf(mle0) !== prefixOf(mle1)) fail(`phase5: ML-EID mesh-local prefixes differ (${prefixOf(mle0)} vs ${prefixOf(mle1)}) — different networks`, tails(node0, node1));
console.log(`[phase5] shared mesh-local prefix ${prefixOf(mle0)}::/64`);

const pingStartLen = node0.serial.length;
// CLI argument order is <addr> <size> <count> <interval>, and the interval is
// in seconds (`PingSender::ParsePingInterval`): "1" is 1 s between requests.
// (Passing "1000" here once scheduled seq2 1000 guest-seconds out, so the run
// timed out in phase 5 with exactly one reply received — the guest was right.)
sendLine(node0, `ot ping ${mle1} 8 3 1`);
let pingReplies = 0, pingStats = null;
pumpUntil(node0, node1, () => {
  const seg = node0.serial.slice(pingStartLen);
  pingReplies = [...seg.matchAll(/bytes from [0-9a-f:]+: icmp_seq=/gi)].length;
  const m = seg.match(/(\d+) packets transmitted, (\d+) packets received/);
  if (m) pingStats = { tx: +m[1], rx: +m[2] };
  return pingStats !== null;
}, { phase: 'phase5-ping', capGuestSec: 120, capNode: node0 });
console.log(`[phase5] ping ${mle1}: replies=${pingReplies} stats=${JSON.stringify(pingStats)}`);
if (!pingStats || pingStats.rx < 1) fail(`phase5: ping to ${mle1} got no replies (stats=${JSON.stringify(pingStats)})`, tails(node0, node1));

// UDP server on node1 (joiner), client send from node0 (commissioner).
sendLine(node1, 'ot udp open');
sendLine(node1, `ot udp bind :: ${UDP_PORT}`);
// Wait until the bind's "Done" has printed on node1 after the bind line.
{
  const startLen = node1.serial.length;
  pumpUntil(node0, node1, () => node1.serial.slice(startLen).includes('Done'), { phase: 'phase5-udp-bind', capGuestSec: guestSeconds(node1) + 30, capNode: node1 });
}
sendLine(node0, 'ot udp open');
sendLine(node0, `ot udp send ${mle1} ${UDP_PORT} ${UDP_HELLO}`);
let udpPeerPort = null;
{
  const startLen = node1.serial.length;
  pumpUntil(node0, node1, () => {
    const seg = node1.serial.slice(startLen);
    const m = seg.match(new RegExp(`bytes from [0-9a-f:]+ (\\d+) [^\\n]*${UDP_HELLO}`, 'i'));
    if (m) { udpPeerPort = +m[1]; return true; }
    return false;
  }, { phase: 'phase5-udp-hello', capGuestSec: 120, capNode: node1 });
}
console.log(`[phase5] node1 received UDP "${UDP_HELLO}" from node0 peer port ${udpPeerPort}`);

// UDP reply node1 -> node0 at the parsed peer port completes the echo.
sendLine(node1, `ot udp send ${mle0} ${udpPeerPort} ${UDP_ACK}`);
{
  const startLen = node0.serial.length;
  pumpUntil(node0, node1, () => {
    const seg = node0.serial.slice(startLen);
    return new RegExp(`${UDP_ACK}`).test(seg) && /bytes from/i.test(seg);
  }, { phase: 'phase5-udp-ack', capGuestSec: 120, capNode: node0 });
}
console.log(`[phase5] node0 received UDP "${UDP_ACK}" echo from node1`);

const summary = {
  ok: true,
  kind: 'openthread-commissioner-joiner (not Matter protocol)',
  wasm: path.relative(root, wasmPath), otDir,
  guestSeconds: [+guestSeconds(node0).toFixed(1), +guestSeconds(node1).toFixed(1)],
  framesPumped: [node0.frames, node1.frames],
  receiveRc: { node0: node0.rc, node1: node1.rc },
  leaderNode0: isLeader(node0.serial),
  childNode1: isChild(node1.serial),
  leaderNode1: isLeader(node1.serial),
  joiner: { eui64: joinerEui64, via: eui64Source, pskd: PSKD, joinSuccess: true },
  meshLocalPrefix: prefixOf(mle0) + '::/64',
  mleid: { node0: mle0, node1: mle1 },
  ping: { to: mle1, replies: pingReplies, stats: pingStats },
  udp: { port: UDP_PORT, hello: UDP_HELLO, ack: UDP_ACK, peerPort: udpPeerPort },
  wallSeconds: +((Date.now() - t0) / 1000).toFixed(1),
};
console.log('MATTER-OT COMMISSION PROOF: OK — ' + JSON.stringify(summary));
dumpLogs();
console.log(tails(node0, node1));
