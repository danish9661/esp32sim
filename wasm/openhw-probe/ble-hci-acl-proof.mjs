// Gap 1 proof: H4 ACL fragmentation through the real WASM ABI.
//   node wasm/openhw-probe/ble-hci-acl-proof.mjs [s3|c3|c6|esp32]
// The page pushes one 405-byte H4 ACL packet (400-byte ACL payload: 4-byte L2CAP header
// plus 396 bytes of ATT data) and checks that `ble_hci_rx_push` accepted it and queued
// exactly two fragments. The exact bytes of the fragments and their reassembly are
// asserted by the Rust unit test `a_long_acl_packet_from_the_host_is_fragmented_for_nimble_reassembly`.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { answer } from './ble-hci-controller.mjs';

const chip = process.argv[2] || 'c3';
const r = await setup(chip);
const t0 = performance.now();
// Boot-init commands: answer them so the guest reaches a steady state.
let commandsSeen = 0;
for (let i = 0; i < 400 && commandsSeen < 8; i++) {
  r.run(200_000);
  for (const p of r.takeHci()) {
    commandsSeen++;
    for (const reply of answer(p)) r.push(reply);
  }
}

// One ACL SDU larger than 251 bytes: H4 type + 4-byte ACL header + 400-byte payload.
const pdu = Array.from({ length: 396 }, (_, i) => 0x41 + (i % 26));
const acl = Uint8Array.from([2, 1, 0x20, 0x90, 0x01, 0x8c, 0x01, 4, 0, ...pdu]);
if (acl.length !== 405 || (acl[3] | (acl[4] << 8)) !== 400) throw new Error('fixture is not a 400-byte ACL payload');
const before = r.fragments();
const rc = r.push(acl);
const after = r.fragments();
const wallMs = performance.now() - t0;
// Let the guest's injected VHCI task consume both fragments; it must keep running.
let runRc = 0;
for (let i = 0; i < 6; i++) runRc = r.run(100_000);
for (const p of r.takeHci()) for (const reply of answer(p)) r.push(reply);

const checks = {
  booted: r.bootRc === 0 && r.bleRc === 0 && r.forwardRc === 0,
  guestCommandsSeen: commandsSeen >= 8,
  acceptedLongAcl: rc === 0,
  twoFragments: after - before === 2,
  noHostLogError: !r.logs.some((l) => l.includes('invalid H4') || l.includes('panic')),
  guestStillRunning: runRc === 0,
  cleanRun: r.wasm.esp32sim_forwarding !== undefined ? r.wasm.esp32sim_forwarding(r.emu) === 1 : true,
};
const ev = {
  chip, firmware: r.firmware,
  wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(r.wasmBytes).digest('hex'),
  fragmentRule: 'each H4 ACL fragment carries its own payload length; first keeps PB=0x20, rest PB=0x10; L2CAP header stays in the first',
  input: { bytes: acl.length, hexHead: hex(acl.slice(0, 16)), hexTail: hex(acl.slice(-8)), aclPayloadBytes: 400, l2capPduBytes: 396 },
  fragmentsBefore: before, fragmentsAfter: after, fragmentsEnqueued: after - before,
  pushRc: rc, runRc, cycles: r.cycles(), insns: r.insns(), wallMs,
  wasmUnitProof: 'esp-soc/src/ble/peer.rs::a_long_acl_packet_from_the_host_is_fragmented_for_nimble_reassembly asserts exact bytes and reassembly',
  checks, allGreen: Object.values(checks).every(Boolean),
  serialTail: r.text().slice(-300), logsTail: r.logs.slice(-8),
};
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-acl-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  fragments: ev.fragmentsEnqueued, pushRc: rc, wallMs }));
if (!ev.allGreen) process.exitCode = 2;
