// Native-style `--ble-hci tcp:PORT` backend for the WASM HCI-forwarding path.
// The emulator listens on TCP; a Bumble/BSController-like controller peer
// connects and speaks H4 on the socket. One binary H4 packet per framing
// boundary, exactly the wire format used by esp-emulator's tcp backend.
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { setup, hex, rootDir } from './ble-hci-runner.mjs';
import { answer, opcode } from './ble-hci-controller.mjs';

export class H4Parser {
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

/** Start the emulator-side TCP listener and bridge a controller peer to WASM. */
export async function startTcpHciBackend({ chip = 'c3', port = 0, host = '127.0.0.1', slice = 400_000, maxRounds = 24, onListening } = {}) {
  const r = await setup(chip);
  const rounds = [], peerSent = [], peerHeard = [];
  const peerReplies = [];
  const server = net.createServer();
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(port, host, resolve); });
  const boundPort = server.address().port;
  if (onListening) onListening(boundPort);
  let guestBytes = 0, peerBytes = 0, closed = false, runRc = 0, slices = 0;
  const opened = new Promise((resolve) => server.once('connection', resolve));
  server.on('connection', (peer) => {
    peer.setNoDelay(true);
    peer.on('error', () => {});
    // Packets arriving here are the controller peer's H4 replies; forward them
    // to the guest. The peer itself generates the answers.
    const parser = new H4Parser((packet) => {
      peerHeard.push(hex(packet));
      peerBytes += packet.length;
      peerReplies.push(Uint8Array.from(packet));
    }, 'controller');
    peer.on('data', (chunk) => parser.feed(chunk));
  });
  const peer = await opened;
  while (slices < 5000 && rounds.length < maxRounds) {
    runRc = r.run(slice);
    slices++;
    for (const packet of r.takeHci()) {
      guestBytes += packet.length;
      const round = { n: rounds.length + 1, cycles: r.cycles(), tx: hex(packet), opcode: `0x${opcode(packet).toString(16).padStart(4, '0')}` };
      rounds.push(round);
      if (peer.writable) peer.write(Buffer.from(packet));
      await new Promise((resolve) => setTimeout(resolve, 5));
      const pending = peerReplies.splice(0);
      for (const reply of pending) {
        if (r.push(Uint8Array.from(Buffer.from(reply, 'hex'))) !== 0) throw new Error(`rx push failed for ${reply}`);
        round.rx = hex(reply);
      }
    }
    await new Promise((resolve) => setImmediate(resolve));
    if (runRc !== 0 || peer.destroyed) { closed = true; break; }
  }
  const result = {
    chip, boundPort, rounds, guestBytes, peerBytes, slices, runRc, closed,
    cycles: r.cycles(), insns: r.insns(), firmware: r.firmware, wasmBytes: r.wasmBytes,
    firstTx: rounds[0]?.tx || null, firstRx: rounds[0]?.rx || null, nextTx: rounds[1]?.tx || null,
    peerHeard: peerHeard.slice(0, 30), peerSent: peerSent.slice(0, 30),
    serialTail: r.text().slice(-180), logsTail: r.logs.slice(-6),
  };
  peer.destroy();
  server.close();
  return result;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const args = process.argv.slice(2);
  const value = (name, fallback) => { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : fallback; };
  const result = await startTcpHciBackend({ chip: value('--chip', 'c3'), port: Number(value('--port', 0)) });
  console.log(JSON.stringify({ chip: result.chip, port: result.boundPort, rounds: result.rounds.length,
    firstTx: result.firstTx, firstRx: result.firstRx, nextTx: result.nextTx,
    guestBytes: result.guestBytes, peerBytes: result.peerBytes }));
}
