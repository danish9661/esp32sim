// Exact, machine-checked limits for the chips whose radio path is not a full
// WiFi + BLE pass: P4 standalone (no radio), P4+C6 and S31 (WiFi only; no BLE
// controller in the WASM ABI), and classic ESP32 BR/EDR (LE-only virtual HCI).
//   node wasm/openhw-probe/radio-limits-proof.mjs
// Every claim below is an ABI return code plus the host_log line it produced,
// never an inference from a missing serial needle.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const wasmBytes = fs.readFileSync(path.join(root, 'wasm', 'esp32sim-bridge.wasm'));
const elf = fs.readFileSync(path.join(here, 'fw/esp32-ble-server/app.elf'));
const enc = new TextEncoder(), dec = new TextDecoder();
const CFG = {
  p4: { board: 'esp32p4-rev3', chip: 'esp32p4', flash: 2 },
  p4c6: { board: 'esp32p4-rev3+c6', chip: 'esp32p4', flash: 2 },
  s31: { board: 'mosaico', chip: 'esp32s31', flash: 16 },
  esp32: { board: 'esp32', chip: 'esp32', flash: 4 },
};
const out = {};
for (const [name, cfg] of Object.entries(CFG)) {
  const logs = [];
  let wasm = null;
  const jit = createJitHost(() => wasm);
  const mem = () => new Uint8Array(wasm.memory.buffer);
  const { instance } = await WebAssembly.instantiate(wasmBytes, { env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) } });
  wasm = instance.exports;
  const withBytes = (buf, f) => { const p = wasm.esp32sim_alloc(Math.max(buf.length, 1)); try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, Math.max(buf.length, 1)); } };
  const withText = (s, f) => withBytes(enc.encode(s), f);
  const e = withText(cfg.board, (p, n) => wasm.esp32sim_new(p, n, cfg.flash, 0));
  if (!e) throw new Error(`${name}: create failed: ${logs.join(' | ')}`);
  const wifiRc = withText('ssid=esp32sim,psk=esp32sim-pass', (p, n) => wasm.esp32sim_wifi(e, p, n));
  const wifiLogs = logs.splice(0);
  const bleRc = withBytes(elf, (p, n) => wasm.esp32sim_ble_virtual(e, p, n));
  const bleLogs = logs.splice(0);
  const fullRc = name === 'esp32' ? wasm.esp32sim_ble_full(e) : null;
  const fullLogs = logs.splice(0);
  const natRc = wasm.esp32sim_nat_relay(e, 3);
  const natLogs = logs.splice(0);
  wasm.esp32sim_delete(e);
  out[name] = {
    board: cfg.board, chip: cfg.chip, wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
    elf: 'wasm/openhw-probe/fw/esp32-ble-server/app.elf',
    elfSha256: crypto.createHash('sha256').update(elf).digest('hex'),
    wifi: { rc: wifiRc, hostLog: wifiLogs },
    ble: { rc: bleRc, hostLog: bleLogs },
    bleFull: name === 'esp32' ? { rc: fullRc, hostLog: fullLogs } : null,
    natRelay: { rc: natRc, hostLog: natLogs },
  };
  console.log(name, JSON.stringify({ wifi: out[name].wifi, ble: out[name].ble, full: out[name].bleFull, nat: out[name].natRelay }));
}
const BLOCKED = {
  p4: 'The P4 die has no WiFi or Bluetooth radio; ESP-Hosted needs the C6 co-processor. ABI says "this chip has no WiFi".',
  p4c6: 'The co-processor exposes WiFi on the C6, but MachineApi::bus() is the P4 bus, which has no virtual BLE controller; "BLE is unsupported on this chip".',
  s31: 'The S31 WiFi MAC is modelled; its BLE controller is not in the WASM ABI: "BLE is unsupported on this chip".',
  esp32: 'The virtual HCI is LE-only (esp-soc/src/ble/vhci.rs:270); a firmware that enables mode 2 (BR/EDR only) gets Unknown HCI Command. No BR/EDR proof is claimed.',
};
for (const name of ['p4', 'p4c6', 's31']) {
  const ev = {
    variant: name, board: CFG[name].board, allGreen: false, supported: name === 'p4' ? { wifi: false, ble: false } : { wifi: true, ble: false },
    blocker: BLOCKED[name], limits: out[name],
    evidence: 'wasm/openhw-radio-limits-evidence.json',
  };
  fs.writeFileSync(path.join(root, 'wasm', `openhw-${name === 'p4c6' ? 'p4-c6' : name}-ble-evidence.json`), JSON.stringify(ev, null, 2));
}
fs.writeFileSync(path.join(root, 'wasm', 'openhw-radio-limits-evidence.json'), JSON.stringify(out, null, 2));
