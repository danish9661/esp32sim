// Boot the official MicroPython firmware on esp32sim and prove a guest `bluetooth`
// script with host truth. No fake serial is synthesized: every MPY-* line is guest
// UART output; the nearby peer / HCI packets are supplied by this host through the
// same ABI the browser worker uses.
//
//   node wasm/openhw-probe/micropython-ble-proof.mjs [c3|s3|c6] [scan|boot|advertise|connect]
//
// Evidence: wasm/openhw-mpy-<chip>-<script>-evidence.json
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const chip = process.argv[2] || 'c3';
const script = process.argv[3] || 'scan';
const CFG = {
  c3: { board: 'esp32c3', rom: 'esp32c3_rev3_rom.elf', fw: 'ESP32_GENERIC_C3-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_C3-20260824-v1.29.0.elf' },
  s3: { board: 'none', rom: 'esp32s3_rev0_rom.elf', fw: 'ESP32_GENERIC_S3-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_S3-20260824-v1.29.0.elf' },
  c6: { board: 'esp32c6', rom: 'esp32c6_rev0_rom.elf', fw: 'ESP32_GENERIC_C6-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_C6-20260824-v1.29.0.elf' },
};
if (!(chip in CFG)) throw new Error(`unknown chip ${chip}`);
const cfg = CFG[chip];
const fwDir = path.join(root, 'web', 'wasm', 'fw');
const file = (rel) => path.join(fwDir, rel);
const vfs = path.join(fwDir, 'public', `mpy-${script}-vfs.bin`);
const wasmPath = process.env.ESP32SIM_WASM || path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [], serial = [], bleLines = [];
const NEARBY = 'name=OpenHW-Peer,addr=60:55:f9:00:11:24,type=public,rssi=-60';
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } }
const withText = (s, f) => withBytes(enc.encode(s), f);
const emu = withText(cfg.board, (p, n) => wasm.esp32sim_new(p, n, 4, 0));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
const rom = withBytes(fs.readFileSync(file(cfg.rom)), (p, n) => wasm.esp32sim_load(emu, 0, p, n));
const fw = fs.readFileSync(file(cfg.fw));
const fwRc = withBytes(fw, (p, n) => wasm.esp32sim_load_at(emu, 0, p, n));
const vfsBytes = fs.readFileSync(vfs);
const vfsRc = withBytes(vfsBytes, (p, n) => wasm.esp32sim_load_at(emu, 0x200000, p, n));
const elf = fs.readFileSync(file(cfg.elf));
const bleRc = withBytes(elf, (p, n) => wasm.esp32sim_ble_virtual(emu, p, n));
// The observer script needs a nearby peer; the peripheral script needs the
// built-in virtual controller to connect to the guest instead.
const nearbyRc = script === 'scan'
  ? withText(NEARBY, (p, n) => wasm.esp32sim_ble_nearby(emu, p, n)) : 0;
const bootRc = wasm.esp32sim_boot(emu, 0);
const hz = wasm.esp32sim_cpu_hz(emu);
const loads = { rom, fw: fwRc, vfs: vfsRc, ble: bleRc, nearby: nearbyRc, boot: bootRc };
if (Object.values(loads).some((rc) => rc !== 0)) console.log('LOAD FAILURE', JSON.stringify(loads), logs.slice(-12).join(' | '));
function drain() {
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
  for (;;) {
    const n2 = wasm.esp32sim_ble_virtual_take(emu);
    if (!n2) break;
    bleLines.push(dec.decode(mem().subarray(wasm.esp32sim_ble_ptr(emu), wasm.esp32sim_ble_ptr(emu) + n2)));
  }
}
const target = hz * 12;
const commands = [];
let connected = false;
let rc = 0, slices = 0;
while (wasm.esp32sim_cycles(emu) < target && !rc) {
  rc = wasm.esp32sim_run(emu, 1_000_000, Date.now());
  slices++;
  drain();
  if (script === 'advertise' && !connected && bleLines.some((l) => l.includes(' advertising '))) {
    commands.push(['connect', withText('connect', (p, n) => wasm.esp32sim_ble_virtual_command(emu, p, n))]);
    connected = true;
  }
}
drain();
const text = serial.join('');
const checks = {
  loads: Object.values(loads).every((rc) => rc === 0),
  boot: text.includes('MPY-BLE-BOOT'),
  version: text.includes('MicroPython v1.29.0'),
  active: text.includes('MPY-BLE-ACTIVE True'),
  scan: script !== 'scan' || /MPY-SCAN-RESULT\s+6055f9001124\s+-60/.test(text),
  scanDone: script !== 'scan' || text.includes('MPY-SCAN-DONE 2'),
  advertising: script !== 'advertise' || text.includes('MPY-ADVERTISING'),
  hostSawAdvertising: script !== 'advertise' || bleLines.some((l) => l.includes('advertising name="MPY-Peer"')),
  connected: script !== 'advertise' || /MPY-CONNECTED\s+1/.test(text),
  hostSawConnection: script !== 'advertise' || bleLines.some((l) => l.includes('connected handle=0x0001 guest=peripheral')),
  commandOk: script !== 'advertise' || commands.some(([name, rc]) => name === 'connect' && rc === 0),
  runClean: rc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip, script, board: cfg.board, nearby: script === 'scan' ? NEARBY : null,
  wasm: path.relative(root, wasmPath), wasmSha256: sha(wasmBytes),
  firmware: { rom: sha(fs.readFileSync(file(cfg.rom))), image: sha(fw), elf: sha(elf), vfs: sha(vfsBytes) },
  loads, commands, cpuHz: hz, slices, runRc: rc, emulatedSeconds: wasm.esp32sim_cycles(emu) / hz,
  insns: wasm.esp32sim_insns(emu),
  serialTail: text.slice(-4000), serialBytes: text.length,
  bleLineCount: bleLines.length, bleLines: bleLines.slice(0, 80), bleLinesTail: bleLines.slice(-30),
  logsTail: logs.slice(-20), checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-mpy-${chip}-${script}-evidence.json`), JSON.stringify(ev, null, 2));
console.log(chip, script, JSON.stringify({ ok: ev.allGreen, failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  rc, sec: ev.emulatedSeconds.toFixed(2), insns: ev.insns, ble: bleLines.length,
  boot: text.includes('MPY-BLE-BOOT'), serialTail: text.slice(-300) }));
if (!ev.allGreen) process.exitCode = 2;
