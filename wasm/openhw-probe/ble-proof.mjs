// Browser-worker BLE proof for S3/C3/C6.
//   node wasm/openhw-probe/ble-proof.mjs s3|c3|c6
// Serves this clone statically, drives wasm/worker-ble.js in headless Chromium
// via Playwright, and records scan / connection / ATT read+write evidence.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import { chromium } from '/home/danish1075/Documents/simulator/OpenHW-studio-frontend/node_modules/playwright/index.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const BASE = 'http://127.0.0.1:8792';
const chip = process.argv[2] || 's3';
const CFG = {
  s3: { board: 'none', chipName: 'esp32s3', flash_mb: 4, psram_mb: 2 },
  c3: { board: 'esp32c3', chipName: 'esp32c3', flash_mb: 4, psram_mb: 0 },
  c6: { board: 'esp32c6', chipName: 'esp32c6', flash_mb: 4, psram_mb: 0 },
}[chip];
if (!CFG) throw new Error('unknown chip');
const NEARBY = 'name=OpenHW-Peer,addr=60:55:f9:00:11:24,type=public,rssi=-60';
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const sleepPage = (page, ms) => page.waitForTimeout(ms);

async function run(page, example) {
  const d = `${chip}-ble-${example}`;
  const files = [[0, `/wasm/openhw-probe/fw/${d}/rom.elf`], [1, `/wasm/openhw-probe/fw/${d}/bootloader.bin`],
                 [2, `/wasm/openhw-probe/fw/${d}/ptable.bin`], [3, `/wasm/openhw-probe/fw/${d}/app.bin`]];
  const t0 = Date.now();
  await page.evaluate((cfg) => window.__start(cfg), {
    board: CFG.board, flash_mb: CFG.flash_mb, psram_mb: CFG.psram_mb,
    elf: `/wasm/openhw-probe/fw/${d}/app.elf`, files, nearby: NEARBY,
  });
  const needle = example === 'scan' ? 'Advertised Device:' : 'Characteristic defined!';
  let booted = true;
  try {
    await page.waitForFunction((n) => window.__evidence.text.join('').includes(n) || window.__evidence.error, needle, { timeout: 60000 });
  } catch { booted = false; }
  const commands = [];
  if (example === 'server' && booted) {
    for (const cmd of ['connect', 'discover', 'read 0x0010', 'write 0x0010 6869']) {
      await page.evaluate((c) => window.__command(c), cmd);
      commands.push(cmd);
      await sleepPage(page, 1800);
    }
  }
  const ev = await page.evaluate(() => window.__evidence);
  const wallMs = Date.now() - t0;
  const text = ev.text.join('');
  const lines = ev.bleLines || [];
  const stats = ev.stats || [];
  const last = stats[stats.length - 1] || { time: 0, insns: 0 };
  const replies = ev.replies || [];
  const checks = {
    board: ev.board && ev.board.chip === CFG.chipName,
    enable: replies.some((r) => r.ble === 0),
    nearby: replies.some((r) => r.bleNearby === 0),
    boot: text.includes(needle),
    scan_peer: example !== 'scan' || /OpenHW-Peer/.test(text),
    connected: example !== 'server' || lines.some((l) => /connected handle=/.test(l)),
    read: example !== 'server' || lines.some((l) => /read handle=0x0010/.test(l)),
    write: example !== 'server' || lines.some((l) => /write complete handle=0x0010/.test(l)),
    commands_ok: example !== 'server' || replies.filter((r) => r.bleVirtualCommand !== undefined).length === 4
      && replies.filter((r) => r.bleVirtualCommand !== undefined).every((r) => r.bleVirtualCommand === 0),
  };
  return {
    example, commands, checks, allGreen: Object.values(checks).every(Boolean),
    board: ev.board || null, error: ev.error, status: ev.status,
    wallMs, emulatedSeconds: last.time, insns: last.insns,
    mips: last.insns / (wallMs / 1000) / 1e6, ratio: last.time / (wallMs / 1000),
    statCount: stats.length, pace: ev.pace || null,
    replies, bleLineCount: lines.length, bleLines: lines.slice(0, 60), bleLinesTail: lines.slice(-20),
    serialTail: text.slice(-500), serialBytes: text.length,
  };
}

const browser = await chromium.launch({ headless: true });
const runs = [];
for (const example of ['scan', 'server']) {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(String(e.message)));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  await page.goto(`${BASE}/wasm/openhw-probe/ble-page.html`, { waitUntil: 'load' });
  const r = await run(page, example);
  r.pageErrors = errors.slice(0, 6);
  if (r.pageErrors.length) r.allGreen = false;
  runs.push(r);
  console.log(chip, example, JSON.stringify({ ok: r.allGreen, failed: Object.entries(r.checks).filter(([, v]) => !v).map(([k]) => k),
    bleLines: r.bleLineCount, serial: r.serialTail.slice(-140), wall: r.wallMs, emu: r.emulatedSeconds.toFixed(2), insns: r.insns, mips: r.mips.toFixed(1), ratio: r.ratio.toFixed(2) }));
  await page.close();
}
await browser.close();
const wasmBytes = fs.readFileSync(path.join(root, 'wasm', 'esp32sim-bridge.wasm'));
const ev = {
  chip, board: CFG.board, wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(wasmBytes).digest('hex'),
  worker: 'wasm/worker-ble.js', nearby: NEARBY,
  runs, allGreen: runs.every((r) => r.allGreen),
};
fs.writeFileSync(path.join(root, 'wasm', `openhw-${chip}-ble-evidence.json`), JSON.stringify(ev, null, 2));
if (!ev.allGreen) process.exitCode = 2;
