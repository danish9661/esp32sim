// Gap 5 proof: unencrypted JustWorks-style SMP plus one ATT read and one ATT write
// over forwarded HCI, with a page-side controller/peer (no Bumble, no RF timing).
//   node wasm/openhw-probe/ble-hci-gatt-proof.mjs [s3|c3|c6|esp32]
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { PagePeer } from './ble-hci-page-peer.mjs';
import { opcode } from './ble-hci-controller.mjs';

const chip = process.argv[2] || 'c3';
const r = await setup(chip);
const peer = new PagePeer();
const handle = chip === 'esp32' ? 0x2a : 0x10;
const t0 = performance.now();
const sent = [], received = [];
let connectedAtMs = null, runRc = 0, slices = 0;

function pushAll(packets) {
  for (const p of packets) {
    const rc = r.push(p);
    if (rc !== 0) throw new Error(`push failed for ${hex(p)}`);
    sent.push({ atMs: performance.now() - t0, hex: hex(p), type: p[0] });
  }
}
function pump(maxSlices) {
  for (let i = 0; i < maxSlices; i++) {
    runRc = r.run(50_000);
    slices++;
    for (const p of r.takeHci()) {
      received.push({ atMs: performance.now() - t0, hex: hex(p), type: p[0] });
      pushAll(peer.onGuest(p));
    }
    if (runRc !== 0) break;
  }
}
// Start-up and advertising.
pump(20000);
if (!peer.connected) pump(12000);
const connectedAtCycle = r.cycles();
// SMP exchange (unencrypted JustWorks-style), driven by the peer.
pushAll(peer.startPairing());
pump(400);
const pairingStage = peer.pairing?.stage || null;
// GATT read of the sketch's characteristic value.
pushAll(peer.attRead(handle));
pump(400);
// GATT write of three bytes.
pushAll(peer.attWrite(handle, [0x4f, 0x48, 0x57]));
pump(400);
const readResponse = peer.att.find((p) => p[0] === 0x0b);
const writeResponse = peer.att.find((p) => p[0] === 0x13);
const text = readResponse ? Buffer.from(readResponse.slice(1)).toString('latin1') : null;
const smpResponse = peer.smp.find((p) => p[0] === 0x02);
const checks = {
  booted: r.bootRc === 0 && r.bleRc === 0 && r.forwardRc === 0,
  connected: peer.connected,
  smpPairingResponse: !!smpResponse,
  smpJustWorksCompleted: pairingStage === 'done',
  attReadResponse: !!readResponse && text.length > 0,
  attReadValue: text === 'Hello World says Neil',
  attWriteResponse: !!writeResponse,
  runClean: runRc === 0 && !r.logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, handle: `0x${handle.toString(16).padStart(4, '0')}`, firmware: r.firmware,
  wasm: 'wasm/esp32sim-bridge.wasm', wasmSha256: crypto.createHash('sha256').update(r.wasmBytes).digest('hex'),
  protocol: 'H4 ACL CID 6 (SMP) and CID 4 (ATT) over the forwarded pipe; link left unencrypted; no RF modelled',
  connectedAtMs, connectedAtCycle, pairingStage, smpResponse: smpResponse ? hex(smpResponse) : null,
  attRead: readResponse ? hex(readResponse) : null, attReadText: text,
  attWriteRequest: hex([0x12, handle & 255, handle >> 8, 0x4f, 0x48, 0x57]),
  attWriteResponse: writeResponse ? hex(writeResponse) : null,
  sent: sent.slice(0, 40), received: received.slice(0, 60), observed: peer.observed.slice(0, 40),
  wallMs: performance.now() - t0, cycles: r.cycles(), insns: r.insns(), slices,
  checks, allGreen: Object.values(checks).every(Boolean),
  serialTail: r.text().slice(-240), logsTail: r.logs.slice(-8),
};
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-gatt-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, connected: peer.connected, pairingStage,
  read: text, write: ev.attWriteResponse, wallMs: Math.round(ev.wallMs),
  failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
