// WiFi + NAT/HTTP proof for one chip with the rebuilt WASM.
//   node wasm/openhw-probe/wifi-proof.mjs s3|c3|c6
// Uses esp32sim_wifi + esp32sim_netmon + esp32sim_nat_relay and Node sockets
// as the host network (DNS -> 127.0.0.1, HTTP 200 body) behind the virtual AP.
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import net from 'node:net';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 's3';
const CFG = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 4, psram_mb: 2 },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0 },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0 },
  esp32: { board: 'esp32', chipName: 'esp32', flash_mb: 4, psram_mb: 0, dir: 'esp32-wifi' },
  'ttgo-tdisplay': { board: 'ttgo-tdisplay', chipName: 'esp32', flash_mb: 4, psram_mb: 0, dir: 'esp32-wifi' },
  'ai-thinker-cam': { board: 'ai-thinker-cam', chipName: 'esp32', flash_mb: 4, psram_mb: 0, dir: 'esp32-wifi' },
}[chip];
if (!CFG) throw new Error('unknown chip');
const wasmBytes = fs.readFileSync(path.join(root, 'wasm', 'esp32sim-bridge.wasm'));
const enc = new TextEncoder(), dec = new TextDecoder();
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const logs = [];
const { instance } = await WebAssembly.instantiate(wasmBytes, { env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) } });
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(Math.max(buf.length, 1)); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, Math.max(buf.length, 1)); } }
const withText = (s, f) => withBytes(enc.encode(s), f);
const now = () => performance.now();

const HTTP_BODY = 'OPENHW-WIFI-OK';
const server = http.createServer((req, res) => { res.writeHead(200, { 'Content-Type': 'text/plain' }); res.end(HTTP_BODY); });
await new Promise((resolve) => server.listen(8099, '127.0.0.1', resolve));

const EV = { CONNECTED: 1, FAILED: 2, TCP_DATA: 3, TCP_EOF: 4, TCP_RESET: 5, TX_CREDIT: 6, UDP_DATA: 7, RESOLVED: 8, UNRESOLVED: 9 };
async function runOnce(mode, index) {
  const serial = [], stats = [], boards = [], bleLike = [];
  let netFrames = 0;
  const e = withText(CFG.board, (p, n) => wasm.esp32sim_new(p, n, CFG.flash_mb, CFG.psram_mb));
  if (!e) throw new Error(`create failed: ${logs.join(' | ')}`);
  wasm.esp32sim_set_jit(e, 1);
  const dir = path.join(here, 'fw', CFG.dir || `${chip}-wifi`);
  for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
    if (withBytes(fs.readFileSync(path.join(dir, file)), (p, n) => wasm.esp32sim_load(e, kind, p, n)) !== 0) throw new Error(`load ${file}: ${logs.join(' | ')}`);
  }
  const wifiRc = withText('ssid=esp32sim,psk=esp32sim-pass', (p, n) => wasm.esp32sim_wifi(e, p, n));
  const netmonRc = wasm.esp32sim_netmon(e);
  const relayRc = wasm.esp32sim_nat_relay(e, 1 | 2); // NAT on, host resolves DNS
  if (wifiRc || netmonRc || relayRc) throw new Error(`setup ${wifiRc}/${netmonRc}/${relayRc}: ${logs.join(' | ')}`);
  if (wasm.esp32sim_boot(e, 0) !== 0) throw new Error(`boot: ${logs.join(' | ')}`);

  const event = (kind, id, arg, data = new Uint8Array()) => withBytes(data, (p, n) => wasm.esp32sim_nat_event(e, kind, id, arg, p, n));
  const counts = { resolve: 0, resolved: 0, tcp_connect: 0, tcp_connected: 0, tcp_failed: 0, tcp_data_out: 0, tcp_data_in: 0 };
  const natTrace = [];
  const tcp = new Map(), pending = [];
  const offer = (id) => {
    const f = tcp.get(id);
    while (f && f.queue.length) {
      const chunk = f.queue[0];
      const taken = event(EV.TCP_DATA, id, 0, chunk);
      counts.tcp_data_in += taken;
      if (taken < chunk.length) { f.queue[0] = chunk.subarray(taken); return; }
      f.queue.shift();
    }
    if (f && f.eof && !f.queue.length) { event(EV.TCP_EOF, id, 0); f.eof = false; }
  };
  const records = () => {
    const n = wasm.esp32sim_nat_take(e);
    if (!n) return;
    const p = wasm.esp32sim_nat_ptr(e);
    const buf = mem().slice(p, p + n), view = new DataView(buf.buffer);
    for (let at = 0; at < n;) {
      const op = buf[at], flags = buf[at + 1], port = view.getUint16(at + 2, true), id = view.getUint32(at + 4, true), len = view.getUint32(at + 8, true);
      const data = buf.slice(at + 12, at + 12 + len);
      at += Math.ceil((12 + len) / 4) * 4;
      natTrace.push({ op, flags, port, id, len, data: dec.decode(data).replace(/[^\x20-\x7e]/g, '.').slice(0, 80) });
      if (op === 1) {
        counts.tcp_connect++;
        // The guest sees a routable off-subnet address; the host end of the
        // relay terminates on the local HTTP server.
        const sock = net.connect(port, '127.0.0.1');
        const f = { sock, queue: [], eof: false };
        tcp.set(id, f);
        sock.on('connect', () => { counts.tcp_connected++; pending.push(() => { const rc = event(EV.CONNECTED, id, 65536); natTrace.push({ event: 'CONNECTED', id, rc }); }); });
        sock.on('data', (d) => { f.queue.push(new Uint8Array(d)); pending.push(() => offer(id)); });
        sock.on('end', () => { f.eof = true; pending.push(() => offer(id)); });
        sock.on('error', (err) => { if (sock.connecting) counts.tcp_failed++; pending.push(() => event(sock.connecting ? EV.FAILED : EV.TCP_RESET, id, err.code === 'ECONNREFUSED' ? 1 : 2)); });
      } else if (op === 2) {
        const f = tcp.get(id); counts.tcp_data_out += len;
        if (f) f.sock.write(data, () => pending.push(() => { const rc = event(EV.TX_CREDIT, id, len); natTrace.push({ event: 'TX_CREDIT', id, rc }); }));
      } else if (op === 3) tcp.get(id)?.sock.end();
      else if (op === 4) { const f = tcp.get(id); if (f) { flags & 1 ? f.sock.destroy() : f.sock.end(); tcp.delete(id); } }
      else if (op === 8) {
        counts.resolve++;
        const name = dec.decode(data);
        // The only host name this fixture resolves: the guest's HTTP URL.
        const answer = name.includes('openhw') ? Uint8Array.of(203, 0, 113, 7) : Uint8Array.of(10, 0, 2, 2);
        pending.push(() => { const rc = event(EV.RESOLVED, id, 60, answer); natTrace.push({ event: 'RESOLVED', id, rc }); });
        counts.resolved++;
      }
    }
  };
  const drain = () => {
    const n = wasm.esp32sim_out_take(e);
    for (let i = 0; i < n; i++) {
      const kind = wasm.esp32sim_out_kind(e, i);
      const p = wasm.esp32sim_out_ptr(e, i), len = wasm.esp32sim_out_len(e, i);
      if (kind !== 1) { if (mem()[p] === 5) netFrames++; continue; }
      let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
      if (m.t === 'serial') serial.push(m.data);
      else if (m.t === 'stat') stats.push({ time: Number(m.time), insns: Number(m.insns) });
      else if (m.t === 'board') boards.push({ name: m.name, chip: m.chip });
    }
  };
  const hz = wasm.esp32sim_cpu_hz(e);
  const t0 = now();
  let rc = 0, slices = 0;
  while (true) {
    rc = wasm.esp32sim_run(e, 1_000_000, Date.now()); slices++;
    drain(); records();
    // Let Node's socket events (connect/data) run before applying relay events.
    await new Promise((resolve) => setImmediate(resolve));
    for (const f of pending.splice(0)) f();
    for (const id of tcp.keys()) offer(id);
    if (rc !== 0) break;
    const text = serial.join('');
    if (mode === 'component' && text.includes(`HTTP=200,${HTTP_BODY}`)) break;
    if (mode === 'emulated' && wasm.esp32sim_cycles(e) >= hz * 3) break;
    if (mode === 'wall' && now() - t0 >= 3000) break;
    if (wasm.esp32sim_cycles(e) >= hz * 30) break;
  }
  const wallMs = now() - t0;
  const emuSec = wasm.esp32sim_cycles(e) / hz;
  const insns = wasm.esp32sim_insns(e);
  const text = serial.join('');
  for (const f of tcp.values()) f.sock.destroy();
  wasm.esp32sim_delete(e);
  return {
    mode, index, board: boards[0] || null, setup: { wifiRc, netmonRc, relayRc },
    runRc: rc, slices, wallMs, emulatedSeconds: emuSec, insns, mips: insns / (wallMs / 1000) / 1e6, ratio: emuSec / (wallMs / 1000),
    netFrames, nat: counts, natTrace: natTrace.slice(0, 30), statCount: stats.length, lastStat: stats[stats.length - 1] || null,
    serial: text.slice(-900), serialBytes: text.length,
    checks: {
      board: boards.some((b) => b.chip === CFG.chipName),
      assoc: /wifi:connected with esp32sim|WIFI=CONNECTED/.test(text),
      dhcp: /got ip:10\.0\.2\.15|ip=10\.0\.2\.15/.test(text),
      dns: counts.resolved > 0,
      tcp: counts.tcp_connect > 0 && counts.tcp_connected > 0 && counts.tcp_data_out > 0 && counts.tcp_data_in > 0,
      http: new RegExp(`HTTP=200,${HTTP_BODY}`).test(text),
      netmon: netFrames > 0,
      done: text.includes('WIFI-DONE'),
    },
  };
}

const component = await runOnce('component', 0);
const speed = [await runOnce('emulated', 1), await runOnce('wall', 2)];
const checks = component.checks;
const fwDir = path.join(here, 'fw', CFG.dir || `${chip}-wifi`);
const firmware = Object.fromEntries(['rom.elf', 'bootloader.bin', 'ptable.bin', 'app.bin']
  .map((f) => [f, crypto.createHash('sha256').update(fs.readFileSync(path.join(fwDir, f))).digest('hex')]));
const ev = {
  chip, board: CFG.board, wasm: 'wasm/esp32sim-bridge.wasm', firmware,
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  ap: 'ssid=esp32sim,psk=esp32sim-pass', natRelay: 'flags=3 (NAT on, host DNS), HTTP 200 from 127.0.0.1:8099',
  component, speed, logsTail: logs.slice(-8),
  allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-wifi-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ allGreen: ev.allGreen, failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  nat: component.nat, netFrames: component.netFrames, serial: component.serial.slice(-160),
  speed: [{ mode: speed[0].mode, wall: speed[0].wallMs.toFixed(1), emu: speed[0].emulatedSeconds.toFixed(2), insns: speed[0].insns, mips: speed[0].mips.toFixed(1), ratio: speed[0].ratio.toFixed(2) },
          { mode: speed[1].mode, wall: speed[1].wallMs.toFixed(1), emu: speed[1].emulatedSeconds.toFixed(2), insns: speed[1].insns, mips: speed[1].mips.toFixed(1), ratio: speed[1].ratio.toFixed(2) }] }));
server.close();
if (!ev.allGreen) process.exitCode = 2;
