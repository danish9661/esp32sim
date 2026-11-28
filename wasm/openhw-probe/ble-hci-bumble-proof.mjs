// Gap 4/5 proof: a real Bumble stack consumes the worker's forwarded H4 stream and
// completes a GATT read + write against the emulated firmware.
//   node wasm/openhw-probe/ble-hci-bumble-proof.mjs [s3|c3|c6|esp32]
// A Node WebSocket bridge connects WASM's HCI pipe to Bumble's `ws-server` H4
// transport. No virtual controller code here: Bumble owns the controller and the
// GATT client, exactly as a page running Bumble under Pyodide would.
import net from 'node:net';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { opcode } from './ble-hci-controller.mjs';

const chip = process.argv[2] || 'c3';
const r = await setup(chip);
const t0 = performance.now();

const port = await new Promise((resolve, reject) => {
  const srv = net.createServer();
  srv.once('error', reject);
  srv.listen(0, '127.0.0.1', () => { const p = srv.address().port; srv.close(() => resolve(p)); });
});
const peer = spawn('python3', [path.join(rootDir, 'wasm/openhw-probe/ble-hci-bumble-peer.py'), String(port)],
  { stdio: ['ignore', 'pipe', 'pipe'] });
const events = [], peerLog = [];
peer.stdout.on('data', (chunk) => {
  for (const line of String(chunk).split('\n')) {
    if (!line.trim()) continue;
    try { events.push(JSON.parse(line)); } catch { peerLog.push(line); }
  }
});
peer.stderr.on('data', (chunk) => peerLog.push(String(chunk).slice(0, 2000)));
const waitFor = async (pred, ms) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (pred()) return true;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  return false;
};
if (!await waitFor(() => events.some((e) => e.event === 'ready'), 20000)) {
  peer.kill();
  throw new Error(`Bumble did not start: ${peerLog.join(' | ').slice(0, 500)}`);
}

const ws = new WebSocket(`ws://127.0.0.1:${port}`);
ws.binaryType = 'arraybuffer';   // Node's default is 'blob'; Bumble sends binary frames
const wire = { toBumble: [], fromBumble: [] };
let wsState = 'connecting';
ws.onmessage = (e) => {
  if (!(e.data instanceof ArrayBuffer)) return;
  const bytes = Uint8Array.from(new Uint8Array(e.data));
  wire.fromBumble.push({ atMs: performance.now() - t0, hex: hex(bytes), type: bytes[0] });
  const rc = r.push(bytes);
  if (rc !== 0) r.logs.push(`[emu] Bumble H4 push failed (${rc})`);
};
ws.onerror = () => { wsState = 'error'; };
ws.onclose = () => { if (wsState !== 'error') wsState = 'closed'; };
await new Promise((resolve, reject) => {
  ws.onopen = () => { wsState = 'open'; resolve(); };
  ws.onerror = reject;
});

let slices = 0, runRc = 0;
while (slices < 20000) {
  runRc = r.run(100_000);
  slices++;
  for (const packet of r.takeHci()) {
    wire.toBumble.push({ atMs: performance.now() - t0, hex: hex(packet), opcode: `0x${opcode(packet).toString(16).padStart(4, '0')}` });
    if (ws.readyState === 1) ws.send(packet);
  }
  if (events.some((e) => e.event === 'gatt-complete' || e.event === 'failed')) break;
  if (runRc !== 0 || wsState !== 'open') break;
  if (performance.now() - t0 > 45000) break;
  await new Promise((resolve) => setImmediate(resolve));
}
ws.close();
peer.kill();
const wallMs = performance.now() - t0;
const adv = events.find((e) => e.event === 'advertisement');
const connected = events.find((e) => e.event === 'connected');
const read = events.find((e) => e.event === 'read');
const write = events.find((e) => e.event === 'write');
const readBack = events.find((e) => e.event === 'read-back');
const complete = events.find((e) => e.event === 'gatt-complete');
const failed = events.find((e) => e.event === 'failed');
const checks = {
  booted: r.bootRc === 0 && r.bleRc === 0 && r.forwardRc === 0,
  bumbleStarted: events.some((e) => e.event === 'ready'),
  hciToBumble: wire.toBumble.length >= 8,
  hciFromBumble: wire.fromBumble.length >= 8,
  bumbleSawAdvertisement: !!adv,
  bumbleConnected: !!connected,
  bumbleGattRead: !!read && read.value.length > 0,
  bumbleGattWrite: !!write && write.value === '4f4857',
  bumbleGattReadBack: !!readBack && readBack.value === '4f4857',
  bumbleComplete: !!complete && !failed,
  runClean: runRc === 0 && !r.logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, firmware: r.firmware,
  wasm: 'wasm/esp32sim-bridge.wasm', wasmSha256: crypto.createHash('sha256').update(r.wasmBytes).digest('hex'),
  bumbleVersion: '0.0.231 (installed locally)', transport: 'Bumble ws-server H4 transport <-> worker ble-hci-relay framing',
  port, slices, wallMs, cycles: r.cycles(), insns: r.insns(),
  wireBytes: { toBumble: wire.toBumble.reduce((n, p) => n + p.hex.length / 2, 0),
    fromBumble: wire.fromBumble.reduce((n, p) => n + p.hex.length / 2, 0) },
  wireHead: { toBumble: wire.toBumble.slice(0, 60), fromBumble: wire.fromBumble.slice(0, 60) },
  events, failed, peerLogTail: peerLog.slice(-4),
  note: 'GATT read/write over forwarded HCI with a real Bumble host/controller; no RF timing claimed',
  checks, allGreen: Object.values(checks).every(Boolean),
  serialTail: r.text().slice(-200), logsTail: r.logs.slice(-8),
};
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-bumble-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, events: events.map((e) => e.event),
  read: read?.value, write: write?.value, readBack: readBack?.value, failed: failed?.reason,
  wire: ev.wireBytes, wallMs: Math.round(wallMs),
  failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
