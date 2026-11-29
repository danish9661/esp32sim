// Classic ESP32 BLE over the forwarded HCI pipe, using the additive Bluedroid
// compatibility mode (mode 2): the built-in controller answers HCI commands,
// while this page supplies the link-layer connection event and ATT requests.
// Proves classic reaches advertising, connection and GATT read/write.
//   node wasm/openhw-probe/ble-hci-classic-proof.mjs
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { leConnectionComplete, aclCredit, aclPdu, parseAcl, opcode } from './ble-hci-controller.mjs';

const r = await setup('esp32', { forwardMode: 2 });
const t0 = performance.now();
const hciSeen = [], att = [], eventsPushed = [];
let advertisingAt = null, connected = false, slices = 0, runRc = 0;
function push(...packets) { for (const p of packets) { const rc = r.push(p); if (rc !== 0) throw new Error(`rx push failed ${hex(p)}`); eventsPushed.push(hex(p)); } }
function pump(n) {
  for (let i = 0; i < n; i++) {
    runRc = r.run(50_000);
    slices++;
    for (const p of r.takeHci()) {
      hciSeen.push({ atMs: performance.now() - t0, hex: hex(p), opcode: `0x${opcode(p).toString(16).padStart(4, '0')}` });
      if (p[0] === 1 && opcode(p) === 0x200a && p[4] === 1 && !connected) {
        advertisingAt = performance.now() - t0;
        connected = true;
        push(leConnectionComplete(0, 1));
      } else if (p[0] === 2) {
        const acl = parseAcl(p);
        if (acl) { push(aclCredit()); if (acl.cid === 4) att.push(acl.pdu); }
      }
    }
    if (runRc !== 0) break;
  }
}
pump(6000);
if (!connected) pump(6000);
// GATT read and write on the classic ESP32 characteristic (handle 0x002a).
if (connected) {
  push(aclPdu([0x0a, 0x2a, 0x00], 4, 1));
  pump(400);
  push(aclPdu([0x12, 0x2a, 0x00, 0x4f, 0x48, 0x57], 4, 1));
  pump(400);
}
const readResponse = att.find((p) => p[0] === 0x0b);
const writeResponse = att.find((p) => p[0] === 0x13);
const text = readResponse ? Buffer.from(readResponse.slice(1)).toString('latin1') : null;
const checks = {
  booted: r.bootRc === 0 && r.bleRc === 0 && r.forwardRc === 0,
  modeTwo: r.forwardRc === 0,
  hciPublished: hciSeen.length >= 15,
  advertising: !!advertisingAt,
  connectionEventAccepted: eventsPushed.some((e) => e.startsWith('043e')),
  attRead: !!readResponse && text.length > 0,
  attWrite: !!writeResponse,
  runClean: runRc === 0 && !r.logs.some((l) => l.includes('panic')),
};
const ev = {
  chip: 'esp32',
  mode: '2 (Bluedroid compatibility: built-in HCI command answers + page link events/ACL)',
  firmware: r.firmware,
  wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(r.wasmBytes).digest('hex'),
  advertisingAtMs: advertisingAt, connected, hciCount: hciSeen.length,
  firstHci: hciSeen[0] || null, advertisingEnable: hciSeen.find((p) => p.opcode === '0x200a' && p.hex.endsWith('01')) || null,
  attRead: readResponse ? hex(readResponse) : null, attReadText: text,
  attWrite: writeResponse ? hex(writeResponse) : null,
  eventsPushed: eventsPushed.slice(0, 8),
  hciTail: hciSeen.slice(-12), wallMs: performance.now() - t0, cycles: r.cycles(), insns: r.insns(), slices,
  checks, allGreen: Object.values(checks).every(Boolean),
  serialTail: r.text().slice(-220), logsTail: r.logs.slice(-6),
  note: 'mode 2 is an additive compatibility shim, not a claim that Bluedroid runs against a fully external controller',
};
fs.writeFileSync(path.join(rootDir, 'wasm/openhw-esp32-ble-hci-classic-evidence.json'), JSON.stringify(ev, null, 2));
console.log('esp32', JSON.stringify({ ok: ev.allGreen, advertising: !!advertisingAt, read: text, write: ev.attWrite,
  hci: hciSeen.length, failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
