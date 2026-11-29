// Direct-ABI proof of controller-framed I2C/SPI transaction records.
//   node wasm/openhw-probe/i2c-txn-framing-proof.mjs [s3|c3|c6|esp32|all]
// The guest is the SAME generic component firmware used by components-proof:
// a single Wire transaction to a display-like sink at 0x3C (control byte 0x00
// + 16 framebuffer bytes), a pointer write + 4-byte read at 0x42, and one
// 8-byte SPI.transfer burst. No Adafruit-specific byte pattern is consulted.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const arg = process.argv[2] || 'all';
const CHIPS = arg === 'all' ? ['s3', 'c3', 'c6', 'esp32'] : [arg];
const CFG = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 4, psram_mb: 2, adcPin: 2 },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0, adcPin: 2 },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0, adcPin: 2 },
  esp32: { board: 'esp32', chipName: 'esp32', flash_mb: 4, psram_mb: 0, adcPin: 35 },
};
const wasmBytes = fs.readFileSync(path.join(root, 'wasm/esp32sim-bridge.wasm'));
const sha = crypto.createHash('sha256').update(wasmBytes).digest('hex');
const enc = new TextEncoder(), dec = new TextDecoder();
const hex = (b) => Array.from(b).map((x) => x.toString(16).padStart(2, '0')).join('');
const jit = createJitHost(() => wasm);
let wasm = null;
const logs = [];
const { instance } = await WebAssembly.instantiate(wasmBytes, { env: {
  ...jit.imports, host_log: (p, n) => logs.push(dec.decode(new Uint8Array(wasm.memory.buffer, p, n))),
} });
wasm = instance.exports;
const functions = WebAssembly.Module.exports(new WebAssembly.Module(wasmBytes))
  .filter((e) => e.kind === 'function').map((e) => e.name);
const bridgeExports = functions.filter((n) => n.startsWith('esp32sim_bridge'));
const required = ['esp32sim_bridge_i2c_txn_take', 'esp32sim_bridge_spi_txn_take'];
const missing = required.filter((n) => !functions.includes(n));
const mem = () => new Uint8Array(wasm.memory.buffer);
function withBytes(buf, f) {
  const p = wasm.esp32sim_alloc(buf.length);
  try { mem().set(buf, p); return f(p, buf.length); }
  finally { wasm.esp32sim_free(p, buf.length); }
}
const withText = (s, f) => withBytes(enc.encode(s), f);
function outBuf(len) { const p = wasm.esp32sim_alloc(len); return { p, bytes: () => mem().slice(p, p + len), free: () => wasm.esp32sim_free(p, len) }; }

/** Parse the flat stream: u8 bus/host, u8 addr/rxlen, u8 flags, u8 nack,
 *  u16 len, u16 seq, [u8; len] data, u8 stop. */
function parse(buf) {
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const out = [];
  let off = 0;
  while (off + 9 <= buf.length) {
    const bus = buf[off], addr = buf[off + 1], flags = buf[off + 2], nack = buf[off + 3];
    const len = dv.getUint16(off + 4, true), seq = dv.getUint16(off + 6, true);
    const end = off + 8 + len + 1;
    if (end > buf.length) throw new Error(`record overflow at ${off}: len=${len} stream=${buf.length}`);
    out.push({ bus, addr, read: !!(flags & 1), nack, truncated: !!(flags & 4), seq,
               data: hex(buf.subarray(off + 8, off + 8 + len)), stop: buf[end - 1] });
    off = end;
  }
  return { records: out, trailing: buf.length - off };
}

const results = [];
for (const chip of CHIPS) {
  const cfg = CFG[chip];
  const dir = path.join(here, 'fw', `${chip}-components`);
  const e = withText(cfg.board, (p, n) => wasm.esp32sim_new_bridge(p, n, cfg.flash_mb, cfg.psram_mb));
  if (!e) throw new Error(`${chip}: bridge create failed: ${logs.join(' | ')}`);
  wasm.esp32sim_set_jit(e, 1);
  const setups = {
    display: withBytes(Uint8Array.of(0), (p, n) => wasm.esp32sim_bridge_i2c_set(e, 0, 0x3c, p, n)),
    eeprom: withBytes(Uint8Array.from([0xde, 0xad, 0xbe, 0xef]), (p, n) => wasm.esp32sim_bridge_i2c_set(e, 0, 0x42, p, n)),
    spi2: withBytes(Uint8Array.from([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]), (p, n) => wasm.esp32sim_bridge_spi_set(e, 2, p, n)),
    spi3: withBytes(Uint8Array.from([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]), (p, n) => wasm.esp32sim_bridge_spi_set(e, 3, p, n)),
    adc: wasm.esp32sim_bridge_adc_set(e, cfg.adcPin, 2048),
    gpio: wasm.esp32sim_bridge_gpio_set(e, 4, 0),
  };
  for (const [kind, file] of [[0, 'rom.elf'], [1, 'bootloader.bin'], [2, 'ptable.bin'], [3, 'app.bin']]) {
    const rc = withBytes(fs.readFileSync(path.join(dir, file)), (p, n) => wasm.esp32sim_load(e, kind, p, n));
    if (rc !== 0) throw new Error(`${chip}: load ${file} failed ${rc}`);
  }
  const bootRc = wasm.esp32sim_boot(e, 0);
  // The generic guest polls GPIO4 for a press before any bus traffic.
  wasm.esp32sim_bridge_gpio_set(e, 4, 1);
  const hz = wasm.esp32sim_cpu_hz(e);
  const serial = [];
  // The generic guest waits ~5 s for a button before the bus traffic, so run
  // a bounded 25 s of EMULATED time (components-proof uses the same window).
  for (let i = 0; i < 400 && wasm.esp32sim_cycles(e) < hz * 25; i++) {
    wasm.esp32sim_run(e, 1_000_000, Date.now());
    const n = wasm.esp32sim_out_take(e);
    for (let k = 0; k < n; k++) {
      if (wasm.esp32sim_out_kind(e, k) !== 1) continue;
      const p = wasm.esp32sim_out_ptr(e, k), len = wasm.esp32sim_out_len(e, k);
      let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
      if (m.t === 'serial') serial.push(m.data);
    }
    if (serial.join('').includes('COMP-DONE')) break;
  }
  const i2cBuf = outBuf(32768);
  const i2cN = wasm.esp32sim_bridge_i2c_txn_take(e, i2cBuf.p, 32768);
  const i2c = parse(i2cBuf.bytes().subarray(0, i2cN));
  i2cBuf.free();
  const spi = { records: [], trailing: 0 };
  for (const host of [2, 3]) {
    const spiBuf = outBuf(4096);
    // ABI: (emu, host, ptr, cap) — dropping `host` makes cap undefined and
    // silently returns zero records (the same trap the old runner hit).
    const spiN = wasm.esp32sim_bridge_spi_txn_take(e, host, spiBuf.p, 4096);
    const part = parse(spiBuf.bytes().subarray(0, spiN));
    spi.records.push(...part.records);
    spi.trailing += part.trailing;
    spiBuf.free();
  }
  spi.records.sort((a, b) => a.seq - b.seq);
  // Drain again: a completed take leaves nothing behind.
  const again = outBuf(32768);
  const againN = wasm.esp32sim_bridge_i2c_txn_take(e, again.p, 32768);
  again.free();
  const text = serial.join('');
  const display = i2c.records.filter((r) => r.addr === 0x3c);
  const eeprom = i2c.records.filter((r) => r.addr === 0x42);
  const checks = {
    board: text.includes('COMP-DONE'),
    display_one_write_transaction: display.length === 1 && !display[0].read && display[0].stop === 1,
    display_control_plus_16_bytes: display[0]?.data === '00' + Array.from({ length: 16 }, (_, i) => (0xa0 + i).toString(16).padStart(2, '0')).join(''),
    eeprom_pointer_write: eeprom.some((r) => !r.read && r.data === '10' && r.stop === 1),
    eeprom_read_records_rw_and_bytes: eeprom.some((r) => r.read && r.data === 'deadbeef' && r.stop === 1),
    // Arduino's SPI.transfer issues one controller USR transfer per byte:
    // eight framed records, not one concatenated byte blob.
    spi_eight_framed_transfers: spi.records.length === 8
      && spi.records.every((r) => (r.bus === 2 || r.bus === 3) && r.addr === 1 && !r.nack && r.stop === 1)
      && spi.records.map((r) => r.data).join('') === '9abcdef001020304',
    monotonic_seq: i2c.records.every((r, i) => i === 0 || r.seq > i2c.records[i - 1].seq),
    all_records_closed: i2c.records.every((r) => r.stop === 1) && spi.records.every((r) => r.stop === 1),
    drained: againN === 0 && i2c.trailing === 0 && spi.trailing === 0,
    guest_needles: /EEPROM=DEADBEEF/i.test(text) && /SSD1306=OK/.test(text) && /MAX7219=1122334455667788/i.test(text),
  };
  const allGreen = Object.values(checks).every(Boolean);
  results.push({ chip, bootRc, setups, cycles: wasm.esp32sim_cycles(e), serialTail: text.slice(-260),
                 i2cRecords: i2c.records, spiRecords: spi.records, checks, allGreen });
  wasm.esp32sim_delete(e);
  console.log(chip, JSON.stringify({ allGreen, i2c: i2c.records, spi: spi.records }));
}

const report = {
  wasmSha256: sha, wasmBytes: wasmBytes.length,
  exports: { functions: functions.length, bridge: bridgeExports.length, missing },
  recordLayout: 'u8 bus/host, u8 addr/rx_len, u8 flags(bit0 read,bit1 nack,bit2 truncated), u8 nack, u16le len, u16le seq, u8[len] data, u8 stop(1=STOP/0=repeated-start)',
  results,
  allGreen: missing.length === 0 && results.every((r) => r.allGreen),
};
const out = path.join(root, 'wasm', 'openhw-i2c-txn-framing-evidence.json');
fs.writeFileSync(out, JSON.stringify(report, null, 2) + '\n');
console.log('EVIDENCE', out, 'allGreen=', report.allGreen);
if (!report.allGreen) process.exitCode = 1;
