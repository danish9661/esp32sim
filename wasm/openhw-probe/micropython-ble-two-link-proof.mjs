// Two simultaneous peer-central links to one MicroPython guest peripheral, over the
// built-in virtual controller (esp32sim_ble_virtual): host connects twice (handles
// 1 and 2; the guest re-advertises after the first connect), writes on link 1,
// disconnects link 1, reads the written value back on link 2, disconnects link 2.
// Every MPY2-* line is guest UART output; host truth is the virtual peer's commands
// and [ble] lines through the same ABI the browser worker uses.
//
//   node wasm/openhw-probe/micropython-ble-two-link-proof.mjs
// ESP32SIM_FW_DIR overrides the firmware directory (the fetched MicroPython images
// live there; tools/fetch-micropython-boards.sh puts them in web/wasm/fw).
//
// The guest image is examples/micropython-ble/advertise2.py packed by
// examples/micropython-ble/build-vfs.sh into web/wasm/fw/public/mpy-advertise2-vfs.bin.
// ESP32SIM_WASM overrides the bridge (default wasm/esp32sim-bridge.wasm): rebuild it
// from this tree first, e.g.
//   . ./tools/wasm-rustflags.sh && cargo build --release --target wasm32-unknown-unknown -p esp32sim-wasm
//   ESP32SIM_WASM=$PWD/target/wasm32-unknown-unknown/release/esp32sim_wasm.wasm \
//     node wasm/openhw-probe/micropython-ble-two-link-proof.mjs
//
// Evidence: wasm/openhw-mpy-c3-advertise2-evidence.json
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const CFG = { board: 'esp32c3', rom: 'esp32c3_rev3_rom.elf', fw: 'ESP32_GENERIC_C3-20260824-v1.29.0.bin', elf: 'ESP32_GENERIC_C3-20260824-v1.29.0.elf' };
const fwDir = process.env.ESP32SIM_FW_DIR || path.join(root, 'web', 'wasm', 'fw');
const file = (rel) => path.join(fwDir, rel);
const vfs = process.env.ESP32SIM_MPY2_VFS || path.join(root, 'web', 'wasm', 'fw', 'public', 'mpy-advertise2-vfs.bin');
const wasmPath = process.env.ESP32SIM_WASM || path.join(root, 'wasm', 'esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [], serial = [], bleLines = [];
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
function withBytes(buf, f) { const p = wasm.esp32sim_alloc(buf.length); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); } }
const withText = (s, f) => withBytes(enc.encode(s), f);
const emu = withText(CFG.board, (p, n) => wasm.esp32sim_new(p, n, 4, 0));
if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(emu, 1);
const rom = withBytes(fs.readFileSync(file(CFG.rom)), (p, n) => wasm.esp32sim_load(emu, 0, p, n));
const fw = fs.readFileSync(file(CFG.fw));
const fwRc = withBytes(fw, (p, n) => wasm.esp32sim_load_at(emu, 0, p, n));
const vfsBytes = fs.readFileSync(vfs);
const vfsRc = withBytes(vfsBytes, (p, n) => wasm.esp32sim_load_at(emu, 0x200000, p, n));
const elf = fs.readFileSync(file(CFG.elf));
const bleRc = withBytes(elf, (p, n) => wasm.esp32sim_ble_virtual(emu, p, n));
const bootRc = wasm.esp32sim_boot(emu, 0);
const hz = wasm.esp32sim_cpu_hz(emu);
const loads = { rom, fw: fwRc, vfs: vfsRc, ble: bleRc, boot: bootRc };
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
const text = () => serial.join('');
const advLines = () => bleLines.filter((l) => l.includes(' advertising ')).length;
const send = (cmd) => withText(cmd, (p, n) => wasm.esp32sim_ble_virtual_command(emu, p, n));
// Stage machine: connect, connect (2), write vh, disconnect (1), read vh, disconnect (2).
const stages = [
  () => /MPY2-ADVERTISING (\d+)/.exec(text()) && advLines() >= 1,
  () => /MPY2-CONNECTED 1\r?\n/.test(text()) && advLines() >= 2,
  () => /MPY2-CONNECTED 2\r?\n/.test(text()),
  () => text().includes('MPY2-GATTS-WRITE 6869'),
  () => /MPY2-DISCONNECTED 1\r?\n/.test(text()),
  () => bleLines.some((l) => l.includes('read handle=') && l.includes('value=6869')),
  () => /MPY2-DISCONNECTED 2\r?\n/.test(text()),
];
const commands = [];
let stage = 0, rc = 0, slices = 0;
const target = hz * 25;
while (wasm.esp32sim_cycles(emu) < target && !rc && stage < stages.length) {
  rc = wasm.esp32sim_run(emu, 1_000_000, Date.now());
  slices++;
  drain();
  if (stage < stages.length && stages[stage]()) {
    const vh = (/MPY2-ADVERTISING (\d+)/.exec(text()) || [])[1];
    const cmd = ['connect', 'connect', `write ${vh} 6869`, 'disconnect', `read ${vh}`, 'disconnect', null][stage];
    if (cmd) commands.push([cmd, send(cmd)]);
    stage++;
  }
}
drain();
const t = text();
const vh = (/MPY2-ADVERTISING (\d+)/.exec(t) || [])[1];
const checks = {
  loads: Object.values(loads).every((rc) => rc === 0),
  boot: t.includes('MPY2-BOOT') && t.includes('MPY2-ACTIVE True'),
  advertising: !!vh,
  connected1: /MPY2-CONNECTED 1(\r?\n|$)/.test(t),
  hostSawHandle1: bleLines.some((l) => l.includes('connected handle=0x0001 guest=peripheral')),
  connected2: /MPY2-CONNECTED 2(\r?\n|$)/.test(t),
  hostSawHandle2: bleLines.some((l) => l.includes('connected handle=0x0002 guest=peripheral')),
  writeOnLink1: t.includes('MPY2-GATTS-WRITE 6869'),
  disconnected1: /MPY2-DISCONNECTED 1(\r?\n|$)/.test(t),
  readOnLink2AfterDisc1: bleLines.some((l) => l.includes('read handle=') && l.includes('value=6869')),
  disconnected2: /MPY2-DISCONNECTED 2(\r?\n|$)/.test(t),
  commandsOk: commands.length === 6 && commands.every(([, c]) => c === 0),
  runClean: rc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip: 'c3', script: 'advertise2', board: CFG.board,
  wasm: path.relative(root, wasmPath), wasmSha256: sha(wasmBytes),
  firmware: { rom: sha(fs.readFileSync(file(CFG.rom))), image: sha(fw), elf: sha(fs.readFileSync(file(CFG.elf))), vfs: sha(vfsBytes) },
  loads, commands, cpuHz: hz, slices, runRc: rc, emulatedSeconds: wasm.esp32sim_cycles(emu) / hz,
  insns: wasm.esp32sim_insns(emu), stagesDone: stage,
  serialTail: t.slice(-4000), serialBytes: t.length,
  bleLineCount: bleLines.length, bleLines: bleLines.slice(0, 80), bleLinesTail: bleLines.slice(-30),
  logsTail: logs.slice(-20), checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm', 'openhw-mpy-c3-advertise2-evidence.json'), JSON.stringify(ev, null, 2));
console.log('c3 advertise2', JSON.stringify({ ok: ev.allGreen, failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  rc, sec: ev.emulatedSeconds.toFixed(2), insns: ev.insns, stages: `${stage}/${stages.length}`, commands,
  serialTail: t.slice(-600) }));
if (!ev.allGreen) process.exitCode = 2;
