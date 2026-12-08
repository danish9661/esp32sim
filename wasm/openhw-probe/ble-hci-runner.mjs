// Shared direct-WASM runner for the BLE HCI forwarding proofs. The page in these
// proofs is Node: it owns the WASM instance, the JIT host imports, and the H4 bytes.
//
// Forwarding-mode mapping — three enumerations exist, do not confuse them:
//   frontend/worker attr      : 1 = external (plain), 2 = Bluedroid compat
//   WASM ABI esp32sim_ble_forward_mode (options.forwardMode here):
//                               0 = off, 1 = plain external, 2 = Bluedroid compat
//   esp-soc Session::forward_hci_mode (internal, mode-1 in each chip's Soc impl):
//                               0 = plain external, 1 = Bluedroid compat
// So "plain mode 0" at the session layer is WASM mode 1. Proofs should pass the
// string names 'plain'/'external' or 'compat' (or a WASM-ABI number 0|1|2).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
export const rootDir = root;
export const CHIPS = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 4, psram_mb: 2, dir: 's3-ble-server' },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0, dir: 'c3-ble-server' },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0, dir: 'c6-ble-server' },
  esp32: { board: 'esp32', chipName: 'esp32', flash_mb: 4, psram_mb: 0, dir: 'esp32-ble-server' },
};
export const hex = (b) => Buffer.from(b).toString('hex');

// Resolve options.forwardMode to the WASM ABI numbering (0 off, 1 plain, 2 compat).
export function resolveForwardMode(value) {
  if (value === undefined || value === null) return 1;
  if (typeof value === 'string') {
    const named = { off: 0, plain: 1, external: 1, compat: 2 };
    if (value in named) return named[value];
    throw new Error(`unknown forwardMode '${value}' (use 'off'|'plain'|'external'|'compat' or WASM ABI 0|1|2)`);
  }
  if (value === 0 || value === 1 || value === 2) return value;
  throw new Error(`forwardMode must be WASM ABI 0 (off), 1 (plain external) or 2 (compat); got ${value}. ` +
    `The esp-soc session numbering (0 plain, 1 compat) is internal — pass 'plain' for session mode 0.`);
}

export async function setup(chip = 'c3', options = {}) {
  const cfg = CHIPS[chip];
  if (!cfg) throw new Error(`unknown chip ${chip}`);
  const fwDir = path.join(here, 'fw', cfg.dir);
  const wasmPath = path.join(root, 'wasm', 'esp32sim-bridge.wasm');
  const wasmBytes = fs.readFileSync(wasmPath);
  const enc = new TextEncoder(), dec = new TextDecoder();
  const logs = [], serial = [], bleLines = [];
  let wasm = null;
  const jit = createJitHost(() => wasm);
  const mem = () => new Uint8Array(wasm.memory.buffer);
  const { instance } = await WebAssembly.instantiate(wasmBytes, {
    env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
  });
  wasm = instance.exports;
  const required = ['esp32sim_ble_forward', 'esp32sim_ble_forward_mode', 'esp32sim_ble_forwarding',
    'esp32sim_ble_hci_take', 'esp32sim_ble_hci_ptr', 'esp32sim_ble_hci_len', 'esp32sim_ble_hci_rx_push'];
  const missing = required.filter((name) => typeof wasm[name] !== 'function');
  if (missing.length) throw new Error(`WASM is missing the HCI ABI: ${missing.join(', ')}`);
  function withBytes(buf, f) {
    const p = wasm.esp32sim_alloc(buf.length);
    try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); }
  }
  const withText = (s, f) => withBytes(enc.encode(s), f);
  const emu = withText(cfg.board, (p, n) => wasm.esp32sim_new(p, n, cfg.flash_mb, cfg.psram_mb));
  if (!emu) throw new Error(`create failed: ${logs.join(' | ')}`);
  wasm.esp32sim_set_jit(emu, 1);
  const firmware = Object.fromEntries(['rom.elf', 'bootloader.bin', 'ptable.bin', 'app.bin', 'app.elf']
    .map((f) => [f, crypto.createHash('sha256').update(fs.readFileSync(path.join(fwDir, f))).digest('hex')]));
  const loads = [];
  for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
    loads.push(withBytes(fs.readFileSync(path.join(fwDir, file)), (p, n) => wasm.esp32sim_load(emu, kind, p, n)));
  }
  if (loads.some((rc) => rc !== 0)) throw new Error(`load failed ${JSON.stringify(loads)}: ${logs.join(' | ')}`);
  const bleRc = withBytes(fs.readFileSync(path.join(fwDir, 'app.elf')), (p, n) => wasm.esp32sim_ble_virtual(emu, p, n));
  if (bleRc !== 0) throw new Error(`esp32sim_ble_virtual failed (${bleRc}): ${logs.join(' | ')}`);
  const mode = resolveForwardMode(options.forwardMode);
  const forwardRc = wasm.esp32sim_ble_forward_mode(emu, mode);
  if (forwardRc !== 0) throw new Error(`esp32sim_ble_forward_mode(${mode}) failed (${forwardRc}): ${logs.join(' | ')}`);
  const forwarding0 = wasm.esp32sim_ble_forwarding(emu);
  if (mode !== 0 && forwarding0 !== 1) throw new Error(`HCI forwarding not installed for mode ${mode} (forwarding=${forwarding0})`);
  if (mode === 0 && forwarding0 !== 0) throw new Error(`HCI forwarding unexpectedly installed for mode 0`);
  const bootRc = wasm.esp32sim_boot(emu, 0);
  const hz = wasm.esp32sim_cpu_hz(emu);

  function drain() {
    const n = wasm.esp32sim_out_take(emu);
    for (let i = 0; i < n; i++) {
      if (wasm.esp32sim_out_kind(emu, i) !== 1) continue;
      const p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
      let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
      if (m.t === 'serial') serial.push(m.data);
    }
  }
  function takeBleLines() {
    for (;;) {
      const n = wasm.esp32sim_ble_virtual_take(emu);
      if (!n) break;
      const p = wasm.esp32sim_ble_ptr(emu);
      bleLines.push(dec.decode(mem().subarray(p, p + n)));
    }
  }
  function takeHci() {
    const n = wasm.esp32sim_ble_hci_take(emu);
    const packets = [];
    for (let i = 0; i < n; i++) {
      const len = wasm.esp32sim_ble_hci_len(emu, i), p = wasm.esp32sim_ble_hci_ptr(emu, i);
      packets.push(Uint8Array.from(mem().subarray(p, p + len)));
    }
    return packets;
  }
  function push(packet) { return withBytes(packet, (p, n) => wasm.esp32sim_ble_hci_rx_push(emu, p, n)); }
  function run(cycles) { const rc = wasm.esp32sim_run(emu, cycles, Date.now()); drain(); takeBleLines(); return rc; }
  return { chip, cfg, emu, wasm, wasmBytes, wasmPath, firmware, loads, bleRc, forwardRc, bootRc, hz,
    forwardMode: mode, forwardModeName: mode === 0 ? 'off' : mode === 1 ? 'plain' : 'compat',
    sessionForwardMode: mode === 0 ? null : mode - 1, forwarding0, forwarding: () => wasm.esp32sim_ble_forwarding(emu),
    logs, serial, bleLines, mem, withBytes, drain, takeBleLines, takeHci, push, run,
    fragments: () => wasm.esp32sim_ble_hci_rx_fragments(emu),
    cycles: () => wasm.esp32sim_cycles(emu), insns: () => wasm.esp32sim_insns(emu),
    text: () => serial.join('') };
}
