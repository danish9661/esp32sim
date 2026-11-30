// MicroPython guest BLE peripheral against a real Bumble central over the forwarded H4 pipe.
//   node wasm/openhw-probe/micropython-ble-hci-proof.mjs [c3] [advertise]
// The guest is stock MicroPython v1.29.0 (ESP32_GENERIC_C3) running examples/
// micropython-ble/advertise.py from a LittleFS image. Bumble owns the controller;
// every H4 byte in the evidence crossed the real esp32sim_ble_hci_* ABI.
//
//   node wasm/openhw-probe/micropython-ble-hci-proof.mjs c3 advertise
import fs from 'node:fs';
import path from 'node:path';
import net from 'node:net';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 'c3';
const script = process.argv[3] || 'advertise';
const CFG = {
  c3: { board: 'esp32c3', rom: 'esp32c3_rev3_rom.elf', fw: 'ESP32_GENERIC_C3-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_C3-20260824-v1.29.0.elf' },
  s3: { board: 'none', rom: 'esp32s3_rev0_rom.elf', fw: 'ESP32_GENERIC_S3-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_S3-20260824-v1.29.0.elf' },
  c6: { board: 'esp32c6', rom: 'esp32c6_rev0_rom.elf', fw: 'ESP32_GENERIC_C6-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_C6-20260824-v1.29.0.elf' },
};
if (!(chip in CFG)) throw new Error(`unknown chip ${chip}`);
const cfg = CFG[chip];
const fwDir = path.join(root, 'web', 'wasm', 'fw');
const file = (rel) => path.join(fwDir, rel);
const wasmPath = process.env.ESP32SIM_WASM || path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [], serial = [], bleLines = [];
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } }
const withText = (s, f) => withBytes(enc.encode(s), f);
const emu = withText(cfg.board, (p, n) => wasm.esp32sim_new(p, n, 4, 0));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
const rom = withBytes(fs.readFileSync(file(cfg.rom)), (p, n) => wasm.esp32sim_load(emu, 0, p, n));
const fw = fs.readFileSync(file(cfg.fw));
const fwRc = withBytes(fw, (p, n) => wasm.esp32sim_load_at(emu, 0, p, n));
const vfs = fs.readFileSync(path.join(fwDir, 'public', `mpy-${script}-vfs.bin`));
const vfsRc = withBytes(vfs, (p, n) => wasm.esp32sim_load_at(emu, 0x200000, p, n));
const elf = fs.readFileSync(file(cfg.elf));
const bleRc = withBytes(elf, (p, n) => wasm.esp32sim_ble_virtual(emu, p, n));
const forwardRc = wasm.esp32sim_ble_forward_mode(emu, 1);
const bootRc = wasm.esp32sim_boot(emu, 0);
const hz = wasm.esp32sim_cpu_hz(emu);
const loads = { rom, fw: fwRc, vfs: vfsRc, ble: bleRc, forward: forwardRc, boot: bootRc };
if (Object.values(loads).some((rc) => rc !== 0)) throw new Error(`load failed ${JSON.stringify(loads)}: ${logs.slice(-8).join(' | ')}`);
function drain() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
  for (;;) {
    const c = wasm.esp32sim_ble_virtual_take(emu);
    if (!c) break;
    const p = wasm.esp32sim_ble_ptr(emu);
    bleLines.push(dec.decode(mem().subarray(p, p + c)));
  }
}
function takeHci() {
  const n = wasm.esp32sim_ble_hci_take(emu);
  const packets = [];
  for (let i = 0; i < n; i++) {
    const len = wasm.esp32sim_ble_hci_len(emu, i), p = wasm.esp32sim_ble_hci_ptr(emu, i);
    packets.push(Uint8Array.from(mem().subarray(p, p + len)));
  }
  return packets;
}
const push = (packet) => withBytes(packet, (p, n) => wasm.esp32sim_ble_hci_rx_push(emu, p, n));

const t0 = performance.now();
const port = await new Promise((resolve, reject) => {
  const srv = net.createServer();
  srv.once('error', reject);
  srv.listen(0, '127.0.0.1', () => { const p = srv.address().port; srv.close(() => resolve(p)); });
});
const peer = spawn('python3', [path.join(root, 'wasm/openhw-probe/ble-hci-bumble-peer.py'), String(port)], { stdio: ['ignore', 'pipe', 'pipe'] });
const events = [], peerLog = [];
peer.stdout.on('data', (chunk) => {
  for (const line of String(chunk).split('\n')) {
    if (!line.trim()) continue;
    try { events.push(JSON.parse(line)); } catch { peerLog.push(line); }
  }
});
peer.stderr.on('data', (chunk) => peerLog.push(String(chunk).slice(0, 1500)));
const waitFor = async (pred, ms) => {
  const end = Date.now() + ms;
  while (Date.now() < end) { if (pred()) return true; await new Promise((r) => setTimeout(r, 25)); }
  return false;
};
if (!await waitFor(() => events.some((e) => e.event === 'ready'), 20000)) {
  peer.kill();
  throw new Error(`Bumble did not start: ${peerLog.join(' | ').slice(0, 600)}`);
}
const ws = new WebSocket(`ws://127.0.0.1:${port}`);
ws.binaryType = 'arraybuffer';
const wire = { toBumble: [], fromBumble: [] };
ws.onmessage = (e) => {
  if (!(e.data instanceof ArrayBuffer)) return;
  const bytes = Uint8Array.from(new Uint8Array(e.data));
  wire.fromBumble.push({ atMs: performance.now() - t0, hex: Buffer.from(bytes).toString('hex'), type: bytes[0] });
  if (push(bytes) !== 0) logs.push('[emu] Bumble H4 push failed');
};
await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });

// Bumble's LocalLink does not deliver the LE Connection Complete event to the
// peripheral controller (only to the initiating one), so NimBLE never raises a
// central-connect IRQ even though ACL/GATT works. When explicitly requested,
// the host supplies the event a real peripheral controller would emit. It is
// recorded in the evidence and is never enabled by default.
const injectConn = process.env.MPY_INJECT_CONN === '1';
const CONNECTION_COMPLETE = Uint8Array.from(Buffer.from('043e130a010001000000ffeeddccbbaa0600000000c800', 'hex'));
let injected = false;
let slices = 0, runRc = 0;
while (slices < 100000) {
  runRc = wasm.esp32sim_run(emu, 100_000, Date.now());
  slices++;
  drain();
  if (injectConn && !injected && events.some((e) => e.event === 'connected')) {
    injected = true;
    push(CONNECTION_COMPLETE);
    wire.fromBumble.push({ atMs: performance.now() - t0, hex: Buffer.from(CONNECTION_COMPLETE).toString('hex'), type: 4, injectedByHost: true });
  }
  for (const packet of takeHci()) {
    wire.toBumble.push({ atMs: performance.now() - t0, hex: Buffer.from(packet).toString('hex'), type: packet[0] });
    if (ws.readyState === 1) ws.send(packet);
  }
  if (events.some((e) => e.event === 'gatt-complete' || e.event === 'failed')) break;
  if (runRc !== 0 || ws.readyState !== 1 || performance.now() - t0 > 90000) break;
  await new Promise((r) => setImmediate(r));
}
ws.close();
peer.kill();
drain();
const wallMs = performance.now() - t0;
const text = serial.join('');
const adv = events.find((e) => e.event === 'advertisement');
const connected = events.find((e) => e.event === 'connected');
const CUSTOM_UUID = 'BEB5483E-36E1-4688-B7F5-EA07361B26A9';
const read = events.find((e) => e.event === 'read' && e.uuid.toUpperCase() === CUSTOM_UUID);
const write = events.find((e) => e.event === 'write' && e.uuid.toUpperCase() === CUSTOM_UUID);
const readBack = events.find((e) => e.event === 'read-back' && e.uuid.toUpperCase() === CUSTOM_UUID);
const complete = events.find((e) => e.event === 'gatt-complete');
const failed = events.find((e) => e.event === 'failed');
const checks = {
  loads: Object.values(loads).every((rc) => rc === 0),
  boot: text.includes('MPY-BLE-BOOT'),
  active: text.includes('MPY-BLE-ACTIVE True'),
  advertising: text.includes('MPY-ADVERTISING'),
  hciToBumble: wire.toBumble.length >= 8,
  hciFromBumble: wire.fromBumble.length >= 8,
  bumbleSawAdvertisement: !!adv,
  bumbleConnected: !!connected,
  // Bumble's LocalLink never sends the LE Connection Complete event to the
  // peripheral controller, so NimBLE does not raise _IRQ_CENTRAL_CONNECT here.
  // Connection is proven by the guest's GATT write + encryption IRQ on handle 1.
  guestSawConnectionTraffic: /MPY-GATTS-WRITE\s+4f4857/.test(text) && /MPY-IRQ-OTHER 28 \(1, 1,/.test(text),
  bumbleGattRead: !!read && read.value === '48656c6c6f20576f726c642073617973204e65696c',
  bumbleGattWrite: !!write && write.value === '4f4857',
  bumbleGattReadBack: !!readBack && readBack.value === '4f4857',
  guestSawWrite: /MPY-GATTS-WRITE\s+4f4857/.test(text),
  bumbleComplete: !!complete && !failed,
  runClean: runRc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, script, board: cfg.board,
  wasm: path.relative(root, wasmPath), wasmSha256: sha(wasmBytes),
  firmware: { rom: sha(fs.readFileSync(file(cfg.rom))), image: sha(fw), elf: sha(elf), vfs: sha(vfs) },
  loads, bumbleVersion: '0.0.231', transport: 'Bumble ws-server H4 <-> esp32sim_ble_hci_* ABI',
  slices, wallMs, emulatedSeconds: wasm.esp32sim_cycles(emu) / hz, insns: wasm.esp32sim_insns(emu),
  wireBytes: { toBumble: wire.toBumble.reduce((n, p) => n + p.hex.length / 2, 0),
    fromBumble: wire.fromBumble.reduce((n, p) => n + p.hex.length / 2, 0) },
  wire: { toBumble: wire.toBumble, fromBumble: wire.fromBumble },
  events, failed: failed || null, peerLogTail: peerLog.slice(-4),
  serialUnique: [...new Set(serial)], serialRawTail: serial.slice(-40),
  bleLines: bleLines.slice(0, 80), logsTail: logs.slice(-12),
  checks, allGreen: Object.values(checks).every(Boolean),
  note: 'Bumble owns the controller; its LocalLink does not emit LE Connection Complete to the peripheral controller, so the guest has no _IRQ_CENTRAL_CONNECT line on this path. The built-in-controller proof micropython-ble-proof.mjs c3 advertise shows that IRQ with host truth. Guest connection traffic and the Bumble connected event are recorded here.',
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-mpy-${chip}-${script}-hci-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, script, JSON.stringify({ ok: ev.allGreen, failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  events: events.map((e) => e.event), wire: ev.wireBytes, wallMs: Math.round(wallMs), serial: ev.serialUnique.slice(-8) }));
if (!ev.allGreen) process.exitCode = 2;
