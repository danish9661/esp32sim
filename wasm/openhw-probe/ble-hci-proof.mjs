// Direct-WASM proof of opt-in external BLE HCI forwarding.
//   node wasm/openhw-probe/ble-hci-proof.mjs [s3|c3|c6|esp32]
// No browser needed: the "page" is this Node process. It loads an application ELF with the
// controller/VHCI symbols, asks the module to forward HCI, and acts as a minimal Bumble-like
// controller: it sees the guest's H4 commands and answers each with an H4 event. The proof
// is that the guest sends its next command only after our event is pushed back in.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 'c3';
const SLICE = Number(process.env.ESP32SIM_SPEED_SLICE || 400_000);
const CFG = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 4, psram_mb: 2, dir: 's3-ble-server' },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0, dir: 'c3-ble-server' },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0, dir: 'c6-ble-server' },
  esp32: { board: 'esp32', chipName: 'esp32', flash_mb: 4, psram_mb: 0, dir: 'esp32-ble-server' },
}[chip];
if (!CFG) throw new Error(`unknown chip ${chip}`);
const fwDir = path.join(here, 'fw', CFG.dir);
const wasmPath = path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [], serial = [], bleLines = [];
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
const REQUIRED = ['esp32sim_ble_forward', 'esp32sim_ble_hci_take', 'esp32sim_ble_hci_ptr',
  'esp32sim_ble_hci_len', 'esp32sim_ble_hci_rx_push'];
const missing = REQUIRED.filter((name) => typeof wasm[name] !== 'function');
if (missing.length) throw new Error(`WASM is missing the HCI ABI: ${missing.join(', ')}`);
function withBytes(buf, f) {
  const p = wasm.esp32sim_alloc(buf.length);
  try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); }
}
const withText = (s, f) => withBytes(enc.encode(s), f);
function drain() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
}
function takeBleLines() {
  for (;;) {
    const n = wasm.esp32sim_ble_virtual_take(emu);
    if (!n) break;
    bleLines.push(dec.decode(mem().subarray(wasm.esp32sim_ble_ptr(emu), wasm.esp32sim_ble_ptr(emu) + n)));
  }
}
function takeHci() {
  const n = wasm.esp32sim_ble_hci_take(emu);
  const packets = [];
  for (let i = 0; i < n; i++) {
    const len = wasm.esp32sim_ble_hci_len(emu, i), p = wasm.esp32sim_ble_hci_ptr(emu, i);
    packets.push(new Uint8Array(mem().subarray(p, p + len)));
  }
  return packets;
}
const hex = (b) => Buffer.from(b).toString('hex');
const op = (b) => b[1] | (b[2] << 8);

// A deliberately small HCI controller. It answers HCI commands with a Command Complete
// (0x0e) event, with a few common responses filled in; a real Bumble controller would do
// the link layer too. Its only job here is to prove the H4 pipe works in both directions.
const COMMANDS = (() => {
  const m = {
    0x1001: [0, 8, 0, 0, 8, 0xff, 0xff, 0, 0],          // Read Local Version Information
    0x1003: [0, 0, 0, 0, 0, 0x40, 0, 0, 0x80],         // Read Local Features
    0x1005: [0, 0xfb, 0, 0, 8, 0, 0, 0],                // Read Buffer Size
    0x1009: [0, 1, 0, 0, 0x49, 0x53, 2],                // Read BD_ADDR
    0x2002: [0, 0xfb, 0, 8],                            // LE Read Buffer Size
    0x2003: [0, 0x40, 0, 0, 0, 0, 0, 0, 0],             // LE Read Local Features (LL Privacy)
    0x2007: [0, 0],                                     // LE Read Advertising TX Power
    0x200f: [0, 8],                                     // LE Read Filter Accept List Size
    0x2018: [0, 1, 2, 3, 4, 5, 6, 7, 8],               // LE Rand (status plus 8 bytes)
    0x201c: [0, 0xff, 0x07, 0, 0, 0, 0, 0, 0],          // LE Read Supported States
    0x202a: [0, 10],                                    // LE Read Resolving List Size
  };
  // Read Local Supported Commands: same supported set the built-in controller reports.
  const commands = Array(65).fill(0);
  for (const [octet, bits] of [[0, 0x20], [2, 0x80], [5, 0xd0], [7, 0xab], [10, 0xf0], [14, 0xf8],
      [15, 0x22], [18, 8], [22, 4], [25, 0xf7], [26, 0xff], [27, 0xff], [28, 8], [34, 0xf8],
      [35, 0x07], [39, 0x04]]) commands[octet + 1] = bits;
  m[0x1002] = commands;
  return m;
})();
function answer(packet) {
  if (packet[0] !== 1 || packet.length < 4 || packet.length !== 4 + packet[3]) return null;
  const opcode = op(packet), p = packet.slice(4);
  let params = COMMANDS[opcode];
  if (opcode === 0x1004) params = [0, p[0], 1, 0, 0, 0, 0, 0x40, 0, 0, 0x80]; // Read Local Extended Features
  if (opcode === 0x2015) params = [0, p[0], p[1], 0xff, 0xff, 0xff, 0xff, 0x1f];
  if (opcode === 0x1405) params = [0, p[0], p[1], 0xc4];
  if (!params) params = [0];
  return Uint8Array.from([4, 14, 3 + params.length, 1, opcode & 255, opcode >> 8, ...params]);
}
function push(packet) {
  return withBytes(packet, (p, n) => wasm.esp32sim_ble_hci_rx_push(emu, p, n));
}

const firmware = Object.fromEntries(['rom.elf', 'bootloader.bin', 'ptable.bin', 'app.bin', 'app.elf']
  .map((f) => [f, crypto.createHash('sha256').update(fs.readFileSync(path.join(fwDir, f))).digest('hex')]));

// Control run: the same ABI with forwarding off must not publish any HCI. The built-in
// virtual controller keeps answering exactly as before.
function control() {
  const e = withText(CFG.board, (p, n) => wasm.esp32sim_new(p, n, CFG.flash_mb, CFG.psram_mb));
  if (!e) return { error: logs.slice(-3).join(' | ') };
  const loads = [];
  for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
    loads.push(withBytes(fs.readFileSync(path.join(fwDir, file)), (p, n) => wasm.esp32sim_load(e, kind, p, n)));
  }
  const elf = fs.readFileSync(path.join(fwDir, 'app.elf'));
  const ble = withBytes(elf, (p, n) => wasm.esp32sim_ble_virtual(e, p, n));
  const rc = wasm.esp32sim_boot(e, 0);
  const hz = wasm.esp32sim_cpu_hz(e);
  let taken = 0;
  for (let i = 0; i < 20 && wasm.esp32sim_cycles(e) < hz * 0.5; i++) {
    if (wasm.esp32sim_run(e, 500_000, Date.now()) !== 0) break;
    taken += wasm.esp32sim_ble_hci_take(e);
  }
  const out = { loads, ble, boot: rc, hciPackets: taken, cycles: wasm.esp32sim_cycles(e) };
  wasm.esp32sim_delete(e);
  return out;
}
const off = control();

// Forwarding run.
const emu = withText(CFG.board, (p, n) => wasm.esp32sim_new(p, n, CFG.flash_mb, CFG.psram_mb));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
const loads = [];
for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
  loads.push(withBytes(fs.readFileSync(path.join(fwDir, file)), (p, n) => wasm.esp32sim_load(emu, kind, p, n)));
}
if (loads.some((rc) => rc !== 0)) throw new Error(`load failed ${JSON.stringify(loads)}: ${logs.join(' | ')}`);
// Order matters to the proof: the ELF supplies the controller/VHCI symbols, forwarding
// then replaces the built-in controller at that intercept point.
const bleRc = withBytes(fs.readFileSync(path.join(fwDir, 'app.elf')), (p, n) => wasm.esp32sim_ble_virtual(emu, p, n));
const forwardRc = wasm.esp32sim_ble_forward(emu, 1);
const forwarding = wasm.esp32sim_ble_forwarding(emu);
const bootRc = wasm.esp32sim_boot(emu, 0);
const hz = wasm.esp32sim_cpu_hz(emu);
const t0 = performance.now();
const rounds = [];
let runRc = 0, slices = 0, firstTx = null, firstReplyAt = null, afterReply = null;
let outstanding = 0;
const BUDGET_MS = 25_000;
while (performance.now() - t0 < BUDGET_MS && rounds.length < 24) {
  runRc = wasm.esp32sim_run(emu, 400_000, Date.now());
  slices++;
  drain();
  takeBleLines();
  const packets = takeHci();
  for (const packet of packets) {
    const record = { n: rounds.length + 1, tx: hex(packet), opcode: `0x${op(packet).toString(16).padStart(4, '0')}`,
      cycles: wasm.esp32sim_cycles(emu), atMs: performance.now() - t0 };
    if (!firstTx) firstTx = record;
    if (firstReplyAt !== null && !afterReply) afterReply = record;
    const answerBytes = answer(packet);
    if (answerBytes) {
      if (push(answerBytes) !== 0) throw new Error(`rx push failed for ${record.tx}`);
      record.rx = hex(answerBytes);
      record.rxAtMs = performance.now() - t0;
      if (firstReplyAt === null) firstReplyAt = performance.now() - t0;
    } else record.rx = null;
    rounds.push(record);
  }
  outstanding += packets.length;
  if (!packets.length && !firstTx && slices > 400) break;   // no BLE start-up seen
  if (runRc !== 0) break;
}
const wallMs = performance.now() - t0;
const emulatedSeconds = wasm.esp32sim_cycles(emu) / hz;
const insns = wasm.esp32sim_insns(emu);
const serialText = serial.join('');
const checks = {
  exports: missing.length === 0,
  elfAccepted: bleRc === 0,
  forwardAccepted: forwardRc === 0,
  forwardingOn: forwarding === 1,
  booted: bootRc === 0,
  loads: loads.every((rc) => rc === 0),
  defaultOff: off.hciPackets === 0 && off.boot === 0,
  guestHciSeen: !!firstTx,
  pageAnswered: firstReplyAt !== null,
  guestContinued: !!afterReply,
  runClean: runRc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, board: CFG.board, firmware, wasm: path.relative(root, wasmPath),
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  abi: REQUIRED, bootRc, bleRc, forwardRc, forwarding,
  protocol: 'one H4 packet per ABI call; command/event round trip; Command Complete 0x0e with status 0',
  off, rounds, firstTx, firstReplyAtMs: firstReplyAt, afterReply,
  checks, allGreen: Object.values(checks).every(Boolean),
  speed: { wallMs, emulatedSeconds, insns, mips: insns / (wallMs / 1000) / 1e6,
    ratio: emulatedSeconds / (wallMs / 1000), slices,
    roundTrips: rounds.filter((r) => r.rx).length, msPerRoundTrip: rounds.filter((r) => r.rx).length
      ? wallMs / rounds.filter((r) => r.rx).length : null },
  bleLineCount: bleLines.length, bleLinesHead: bleLines.slice(0, 12),
  serialBytes: serialText.length, serialTail: serialText.slice(-600),
  logsTail: logs.slice(-12),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-ble-hci-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  firstTx: firstTx && firstTx.tx, firstRx: rounds.find((r) => r.rx)?.rx, nextTx: afterReply && afterReply.tx,
  rounds: ev.speed.roundTrips, wallMs, emulatedSeconds, insns }));
if (!ev.allGreen) process.exitCode = 2;
