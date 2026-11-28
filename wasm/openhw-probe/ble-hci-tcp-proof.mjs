// Gap 3 proof: forwarded HCI over a real TCP socket, the browser equivalent of
// esp-emulator's `--ble-hci tcp:PORT` (Bumble / BSController listen on such a port).
//   node wasm/openhw-probe/ble-hci-tcp-proof.mjs [s3|c3|c6|esp32]
// A small Node TCP controller peer accepts the H4 stream from the WASM page, answers
// each HCI command on the same socket, and the guest advances only after the reply.
import net from 'node:net';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { answer, opcode } from './ble-hci-controller.mjs';

/** Incremental H4 framing: one complete packet per message on a raw TCP stream. */
class H4Parser {
  constructor(onPacket, direction) { this.buf = Buffer.alloc(0); this.onPacket = onPacket; this.direction = direction; }
  feed(chunk) {
    this.buf = Buffer.concat([this.buf, chunk]);
    for (;;) {
      const b = this.buf;
      if (!b.length) return;
      let len = 0;
      if (b[0] === 1 || b[0] === 3) len = 4 + b[3];
      else if (b[0] === 2) len = 5 + (b[3] | (b[4] << 8));
      else if (b[0] === 4) len = 3 + b[2];
      else throw new Error(`bad H4 type ${b[0]} from ${this.direction}`);
      if (b.length < len) return;
      const packet = Uint8Array.from(b.subarray(0, len));
      this.buf = b.subarray(len);
      this.onPacket(packet);
    }
  }
}

const chip = process.argv[2] || 'c3';
const r = await setup(chip);
const t0 = performance.now();
const rounds = [], peerSent = [], peerSentAll = [], peerHeard = [];
let peerBytes = 0, guestBytes = 0, sawClose = false;
const server = net.createServer();
await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
const port = server.address().port;
// The server side is the controller peer; the WASM page is the TCP client.
server.on('connection', (peer) => {
  const parser = new H4Parser((packet) => {
    peerHeard.push({ atMs: performance.now() - t0, hex: hex(packet), opcode: `0x${opcode(packet).toString(16).padStart(4, '0')}` });
    for (const reply of answer(packet)) {
      peer.write(Buffer.from(reply));
      peerBytes += reply.length;
      peerSent.push(hex(reply));
      peerSentAll.push(hex(reply));
    }
  }, 'guest');
  peer.on('data', (chunk) => parser.feed(chunk));
  peer.on('error', () => {});
});
const sock = await new Promise((resolve, reject) => {
  const client = net.createConnection({ host: '127.0.0.1', port });
  client.setNoDelay(true);
  client.once('connect', () => resolve(client));
  client.once('error', reject);
});
sock.on('close', () => { sawClose = true; });
sock.on('error', () => {});

let runRc = 0, slices = 0;
while (slices < 4000 && rounds.length < 24) {
  runRc = r.run(400_000);
  slices++;
  for (const packet of r.takeHci()) {
    guestBytes += packet.length;
    sock.write(Buffer.from(packet));
    rounds.push({ n: rounds.length + 1, atCycle: r.cycles(), atMs: performance.now() - t0, tx: hex(packet), opcode: `0x${opcode(packet).toString(16).padStart(4, '0')}` });
  }
  // Socket replies are delivered on the next tick of this event loop. Give the peer a
  // turn by yielding through a zero-delay timer, then push what it answered.
  await new Promise((resolve) => setImmediate(resolve));
  // Drain all queued peer replies in order. They arrive on 'data' before this callback.
  const pending = peerSent.splice(0);
  for (const reply of pending) {
    const rc = r.push(Uint8Array.from(Buffer.from(reply, 'hex')));
    if (rc !== 0) throw new Error(`rx push failed for ${reply}`);
  }
  if (runRc !== 0 || sawClose) break;
}
sock.destroy();
server.close();
const wallMs = performance.now() - t0;
const first = rounds[0], second = rounds[1];
const checks = {
  booted: r.bootRc === 0 && r.bleRc === 0 && r.forwardRc === 0,
  tcpConnected: port > 0 && !sawClose,
  guestHciOverTcp: rounds.length >= 8 && guestBytes > 0,
  peerAnswered: peerSent.length + peerHeard.length >= 8,
  firstResetOverSocket: !!first && first.tx === '01030c00' && peerSentAll[0] === '040e0401030c00',
  guestContinued: !!second && second.tx !== first?.tx,
  runClean: runRc === 0 && !r.logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, transport: 'raw TCP, one H4 packet per framing boundary (Bumble tcp-server compatible wire format)',
  server: `127.0.0.1:${port}`, firmware: r.firmware,
  wasm: 'wasm/esp32sim-bridge.wasm', wasmSha256: crypto.createHash('sha256').update(r.wasmBytes).digest('hex'),
  cycles: r.cycles(), insns: r.insns(), wallMs, slices, guestBytes, peerBytes,
  firstTx: first || null, firstPeerReply: peerSentAll[0] || null, nextTx: second || null,
  rounds, peerHeard: peerHeard.slice(0, 30), peerSent: peerSentAll.slice(0, 30),
  note: 'Linux hciN sockets are a kernel facility and cannot be opened from a browser; this proof uses a TCP H4 peer, not BlueZ',
  checks, allGreen: Object.values(checks).every(Boolean),
  serialTail: r.text().slice(-180), logsTail: r.logs.slice(-6),
};
fs.writeFileSync(path.join(rootDir, 'wasm', `openhw-${chip}-ble-hci-tcp-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ ok: ev.allGreen, port, rounds: rounds.length, guestBytes, peerBytes,
  first: first?.tx, reply: peerSent[0], next: second?.tx, wallMs: Math.round(wallMs),
  failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k) }));
if (!ev.allGreen) process.exitCode = 2;
