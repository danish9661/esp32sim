// Second independent H4 implementation: a Rust controller peer compiled from
// wasm/openhw-probe/h4_peer.rs connects to the WASM TCP backend and answers HCI.
// No Bumble, Node responder or Python code is involved on the controller side.
//   rustc --edition 2021 -C opt-level=1 -o target/h4_peer wasm/openhw-probe/h4_peer.rs
//   node wasm/openhw-probe/ble-hci-rust-peer-proof.mjs [chip]
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { startTcpHciBackend } from './ble-hci-tcp-backend.mjs';
import { rootDir } from './ble-hci-runner.mjs';

const chip = process.argv[2] || 'c3';
const binary = path.join(rootDir, 'target/h4_peer');
if (!fs.existsSync(binary)) throw new Error(`build target/h4_peer first: rustc --edition 2021 -C opt-level=1 -o target/h4_peer wasm/openhw-probe/h4_peer.rs`);
let resolvePort;
const portReady = new Promise((resolve) => { resolvePort = resolve; });
const backend = startTcpHciBackend({ chip, onListening: resolvePort });
const port = await portReady;
const child = spawn(binary, [String(port)], { stdio: ['ignore', 'pipe', 'pipe'] });
const stderr = [];
child.stderr.on('data', (c) => stderr.push(String(c).slice(0, 200)));
const result = await backend;
const checks = {
  rounds: result.rounds.length >= 8,
  firstReset: result.firstTx === '01030c00' && result.firstRx === '040e0401030c00',
  guestContinued: !!result.nextTx && result.nextTx !== result.firstTx,
  bytesBothWays: result.guestBytes > 0 && result.peerBytes > 0,
  clean: result.runRc === 0 && !result.logsTail.some((l) => l.includes('panic')),
  peerAlive: stderr.length === 0,
};
const ev = {
  chip, controller: 'Rust H4 peer (wasm/openhw-probe/h4_peer.rs, compiled with rustc 1.99.1)',
  port, wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(fs.readFileSync(path.join(rootDir, 'wasm/esp32sim-bridge.wasm'))).digest('hex'),
  rounds: result.rounds.length, firstTx: result.firstTx, firstRx: result.firstRx, nextTx: result.nextTx,
  guestBytes: result.guestBytes, peerBytes: result.peerBytes, cycles: result.cycles, insns: result.insns,
  peerStderr: stderr.slice(0, 3), checks, allGreen: Object.values(checks).every(Boolean),
  note: 'independent H4 implementation; no BlueZ or RF parity claim',
};
child.kill();
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-rust-peer-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, rounds: ev.rounds, first: ev.firstTx, reply: ev.firstRx,
  next: ev.nextTx, bytes: [ev.guestBytes, ev.peerBytes], failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
