// WiFi NAT proof for the IDF guests: ESP32-S31 (board `mosaico`) and the
// ESP32-P4 rev >= 3 with its ESP32-C6 co-processor (board `esp32p4-rev3+c6`).
//   node wasm/openhw-probe/idf-wifi-proof.mjs s31|p4c6
// Same direct-WASM ABI, images and host NAT relay as wifi-proof.mjs; the guest
// here is a pinned IDF station image (no Arduino HTTP client), so the checks
// name exactly what that image exercises: association, DHCP and its own
// gateway ICMP / ESP-Hosted SDIO path, with the NAT records that actually
// crossed the relay. No app-level TCP is claimed for these two images.
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import net from 'node:net';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 's31';
const CFG = {
  s31: {
    board: 'mosaico', chipName: 'esp32s31', flash_mb: 16, psram_mb: 0, dir: 's31-wifi',
    assoc: /CONNECTED channel=/, dhcp: /GOT_IP ip=10\.0\.2\.15/, done: /PING done/,
  },
  p4c6: {
    board: 'esp32p4-rev3+c6', chipName: 'esp32p4', flash_mb: 2, psram_mb: 0, dir: 'p4-c6-wifi',
    assoc: /wifi:.*(connected|CONNECTED)/, dhcp: /got ip:10\.0\.2\.15/, done: /got ip:10\.0\.2\.15/,
    coproc: true, stub: 'c6:0x420bac5c=0',
  },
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
  const serial = [], stats = [], boards = [];
  let netFrames = 0;
  const e = withText(CFG.board, (p, n) => wasm.esp32sim_new(p, n, CFG.flash_mb, CFG.psram_mb));
  if (!e) throw new Error(`create failed: ${logs.join(' | ')}`);
  wasm.esp32sim_set_jit(e, 1);
  const dir = path.join(here, 'fw', CFG.dir);
  const loads = [];
  for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
    loads.push([kind, file, withBytes(fs.readFileSync(path.join(dir, file)), (p, n) => wasm.esp32sim_load(e, kind, p, n))]);
  }
  if (CFG.coproc) {
    for (const [kind, file] of [[0, 'c6-rom.elf'], [1, 'c6-bootloader.bin'], [2, 'c6-ptable.bin'], [3, 'c6-app.bin']]) {
      loads.push([kind | 0x100, file, withBytes(fs.readFileSync(path.join(dir, file)), (p, n) => wasm.esp32sim_load(e, kind | 0x100, p, n))]);
    }
    const ot = fs.readFileSync(path.join(dir, 'c6-otadata.bin'));
    loads.push(['flash', 'c6-otadata.bin', withBytes(ot, (p, n) => wasm.esp32sim_load_at(e, 0x80000000 | 0xd000, p, n))]);
  }
  if (loads.some((l) => l[2] !== 0)) throw new Error(`load failed ${JSON.stringify(loads)}: ${logs.join(' | ')}`);
  let stubRc = null;
  if (CFG.stub) stubRc = withText(CFG.stub, (p, n) => wasm.esp32sim_stub_spec(e, p, n));
  const wifiRc = withText('ssid=esp32sim,psk=esp32sim-pass', (p, n) => wasm.esp32sim_wifi(e, p, n));
  const netmonRc = wasm.esp32sim_netmon(e);
  const relayRc = wasm.esp32sim_nat_relay(e, 1 | 2);
  if (wifiRc || netmonRc || relayRc || (stubRc !== null && stubRc !== 0)) throw new Error(`setup ${wifiRc}/${netmonRc}/${relayRc}/${stubRc}: ${logs.join(' | ')}`);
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
  let rc = 0, slices = 0, doneAt = null;
  while (true) {
    rc = wasm.esp32sim_run(e, 1_000_000, Date.now()); slices++;
    drain(); records();
    await new Promise((resolve) => setImmediate(resolve));
    for (const f of pending.splice(0)) f();
    for (const id of tcp.keys()) offer(id);
    const text = serial.join('');
    if (doneAt === null && CFG.done.test(text)) doneAt = { emulatedSeconds: wasm.esp32sim_cycles(e) / hz, wallMs: now() - t0 };
    if (rc !== 0) break;
    if (mode === 'component' && doneAt !== null) break;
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
    mode, index, board: boards[0] || null, setup: { wifiRc, netmonRc, relayRc, stubRc }, loads,
    runRc: rc, slices, wallMs, emulatedSeconds: emuSec, insns, mips: insns / (wallMs / 1000) / 1e6, ratio: emuSec / (wallMs / 1000),
    doneAt, netFrames, nat: counts, natTrace: natTrace.slice(0, 30), statCount: stats.length, lastStat: stats[stats.length - 1] || null,
    serial: text.slice(-1800), serialBytes: text.length,
    checks: {
      board: boards.some((b) => b.chip === CFG.chipName),
      assoc: CFG.assoc.test(text),
      dhcp: CFG.dhcp.test(text),
      netmon: netFrames > 0,
      done: CFG.done.test(text),
    },
  };
}

const component = await runOnce('component', 0);
const speed = [await runOnce('emulated', 1), await runOnce('wall', 2)];
const checks = component.checks;
const fwDir = path.join(here, 'fw', CFG.dir);
const firmware = Object.fromEntries(fs.readdirSync(fwDir).sort()
  .map((f) => [f, crypto.createHash('sha256').update(fs.readFileSync(path.join(fwDir, f))).digest('hex')]));
const ev = {
  chip, board: CFG.board, guest: CFG.coproc ? 'IDF v5.5.4 ESP-Hosted station + C6 slave' : 'IDF v6.1 c6-wifi-station (S31 build)',
  wasm: 'wasm/esp32sim-bridge.wasm', firmware,
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  ap: 'ssid=esp32sim,psk=esp32sim-pass', natRelay: 'flags=3 (NAT on, host DNS)',
  component, speed, logsTail: logs.slice(-8),
  allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-wifi-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, JSON.stringify({ allGreen: ev.allGreen, failed: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  assoc: component.checks.assoc, dhcp: component.checks.dhcp, nat: component.nat, netFrames: component.netFrames,
  doneAt: component.doneAt, serial: component.serial.slice(-260),
  speed: speed.map((s) => ({ mode: s.mode, wall: s.wallMs.toFixed(1), emu: s.emulatedSeconds.toFixed(2), insns: s.insns, mips: s.mips.toFixed(1), ratio: s.ratio.toFixed(2) })) }));
server.close();
if (!ev.allGreen) process.exitCode = 2;
