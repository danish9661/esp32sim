// Proof for the reusable `--ble-hci tcp:PORT` style backend: the WASM emulator
// listens on TCP and a local Node controller peer connects and answers H4.
//   node wasm/openhw-probe/ble-hci-tcp-backend-proof.mjs [s3|c3|c6|esp32]
import net from 'node:net';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { startTcpHciBackend, H4Parser } from './ble-hci-tcp-backend.mjs';
import { answer, hex, opcode } from './ble-hci-controller.mjs';
import { rootDir } from './ble-hci-runner.mjs';

const chip = process.argv[2] || 'c3';
let resolvePort;
const portReady = new Promise((resolve) => { resolvePort = resolve; });
const backend = startTcpHciBackend({ chip, onListening: resolvePort });
const port = await portReady;

let peerHeard = [], peerSent = [], bytesIn = 0, bytesOut = 0;
const peer = await new Promise((resolve, reject) => {
  const sock = net.createConnection({ host: '127.0.0.1', port });
  sock.once('connect', () => resolve(sock));
  sock.once('error', reject);
});
peer.on('error', () => {});
const parser = new H4Parser((packet) => {
  peerHeard.push(hex(packet));
  for (const reply of answer(packet)) { peer.write(Buffer.from(reply)); bytesOut += reply.length; peerSent.push(hex(reply)); }
}, 'guest');
peer.on('data', (chunk) => { bytesIn += chunk.length; parser.feed(chunk); });
const result = await backend;
const checks = {
  listening: port > 0,
  rounds: result.rounds.length >= 8,
  firstReset: result.firstTx === '01030c00' && result.firstRx === '040e0401030c00',
  guestContinued: !!result.nextTx && result.nextTx !== result.firstTx,
  bytesBothWays: bytesIn > 0 && bytesOut > 0,
  peerSawCommands: peerHeard.length >= 8,
  clean: result.runRc === 0 && !result.logsTail.some((l) => l.includes('panic')),
};
const ev = {
  chip, backend: 'wasm/openhw-probe/ble-hci-tcp-backend.mjs --ble-hci tcp:PORT equivalent',
  port, wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(fs.readFileSync(path.join(rootDir, 'wasm/esp32sim-bridge.wasm'))).digest('hex'),
  rounds: result.rounds.length, firstTx: result.firstTx, firstRx: result.firstRx, nextTx: result.nextTx,
  bytesIn, bytesOut, guestBytes: result.guestBytes, peerBytes: result.peerBytes,
  cycles: result.cycles, insns: result.insns, slices: result.slices,
  peerHeard: peerHeard.slice(0, 12),
  note: 'kernel AF_BLUETOOTH/hciN needs CAP_NET_ADMIN; this TCP H4 backend is the supported equivalent',
  checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-tcp-backend-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, port, rounds: ev.rounds, first: ev.firstTx, reply: ev.firstRx,
  next: ev.nextTx, bytes: [bytesIn, bytesOut], failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
