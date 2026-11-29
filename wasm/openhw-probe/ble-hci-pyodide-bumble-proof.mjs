// Gap 3 (browser): Pyodide in a real browser page bridges the WASM guest's
// forwarded H4 stream through a WebSocket echo relay and a minimal Python HCI
// client. One command/event round trip is enough to prove the browser path.
//   node wasm/openhw-probe/ble-hci-pyodide-proof.mjs
import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from '/home/danish1075/Documents/simulator/OpenHW-studio-frontend/node_modules/playwright/index.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const BASE = 'http://127.0.0.1:8792';
const CHIP = 'c3';
const dir = `${CHIP}-ble-server`;
const files = [[0, `/wasm/openhw-probe/fw/${dir}/rom.elf`], [1, `/wasm/openhw-probe/fw/${dir}/bootloader.bin`],
  [2, `/wasm/openhw-probe/fw/${dir}/ptable.bin`], [3, `/wasm/openhw-probe/fw/${dir}/app.bin`]];

// Tiny binary WebSocket echo server: one H4 packet per frame, either direction.
const server = http.createServer();
let echoes = 0;
server.on('upgrade', (req, sock) => {
  const key = req.headers['sec-websocket-key'];
  const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  sock.on('error', () => {});
  sock.on('data', (frame) => {
    // Client frames are masked. Decode the payload and echo an unmasked frame.
    const len0 = frame[1] & 0x7f;
    let off = 2, len = len0;
    if (len0 === 126) { len = frame.readUInt16BE(2); off = 4; }
    else if (len0 === 127) { len = Number(frame.readBigUInt64BE(2)); off = 10; }
    const mask = frame.subarray(off, off + 4); off += 4;
    const payload = Buffer.from(frame.subarray(off, off + len));
    for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i % 4];
    echoes++;
    let header;
    if (len < 126) header = Buffer.from([0x82, len]);
    else { header = Buffer.alloc(4); header[0] = 0x82; header[1] = 126; header.writeUInt16BE(len, 2); }
    sock.write(Buffer.concat([header, payload]));
  });
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const port = server.address().port;

const browser = await chromium.launch({ headless: true });
const page = await browser.newPage();
const errors = [];
page.on('pageerror', (e) => errors.push(String(e.message)));
page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
const t0 = Date.now();
await page.goto(`${BASE}/wasm/openhw-probe/ble-hci-pyodide-bumble-page.html`, { waitUntil: 'load' });
await page.evaluate((cfg) => window.__start(cfg), {
  board: 'esp32c3', flash_mb: 4, psram_mb: 0, wsUrl: `ws://127.0.0.1:${port}`,
  elf: `/wasm/openhw-probe/fw/${dir}/app.elf`, files,
});
let ok = false;
try {
  await page.waitForFunction(() => window.__evidence.tx.length >= 6 && window.__evidence.rx.length >= 6
    && window.__evidence.pyodide !== null, null, { timeout: 180000 });
  ok = true;
} catch { ok = false; }
const ev = await page.evaluate(() => window.__evidence);
const wallMs = Date.now() - t0;
await browser.close();
server.close();
const checks = {
  pyodideLoaded: !!ev.pyodide && !!ev.pyodide.version,
  bumbleLoaded: !!ev.bumble && String(ev.bumble.result).startsWith('OK'),
  websocketEcho: echoes >= 6,
  guestHciToPage: ev.tx.length >= 6,
  pageHciToGuest: ev.rx.length >= 6,
  virtualBleEnabled: ev.replies.some((r) => r.ble === 0),
  forwardingEnabled: ev.replies.some((r) => r.bleForward === 0),
  rxAccepted: ev.replies.some((r) => r.bleHciRx === 0),
  firstRoundTrip: ev.tx[0] === '01030c00' && ev.bumbleReplies[0] === '040e0401030c00',
  bumbleAnsweredCommands: ev.bumbleReplies.length >= 6,
  noPageErrors: errors.length === 0,
};
const out = {
  chip: CHIP, page: 'wasm/openhw-probe/ble-hci-pyodide-bumble-page.html',
  relay: `ws://127.0.0.1:${port} (binary echo, one H4 packet per frame)`,
  pyodide: ev.pyodide, bumble: ev.bumble, wasm: 'wasm/esp32sim-bridge.wasm',
  wasmSha256: crypto.createHash('sha256').update(fs.readFileSync(path.join(root, 'wasm/esp32sim-bridge.wasm'))).digest('hex'),
  echoes, txCount: ev.tx.length, rxCount: ev.rx.length,
  firstTx: ev.tx[0] || null, firstBumbleReply: ev.bumbleReplies[0] || null,
  guestCommands: ev.tx.slice(0, 12), bumbleReplies: ev.bumbleReplies.slice(0, 12), echoedToPage: ev.rx.slice(0, 12),
  replies: ev.replies.slice(0, 12), serialTail: (ev.text || []).join('').slice(-180),
  pageErrors: errors.slice(0, 5), wallMs, checks, allGreen: Object.values(checks).every(Boolean),
  note: 'one browser-page H4 round trip: WASM guest -> worker -> page WebSocket -> Pyodide Python HCI client -> worker rx_push',
};
fs.writeFileSync(path.join(root, 'wasm/openhw-c3-ble-hci-pyodide-bumble-evidence.json'), JSON.stringify(out, null, 2));
console.log(JSON.stringify({ ok: out.allGreen, pyodide: ev.pyodide, bumble: ev.bumble, bumbleFeed: ev.bumbleFeed, echoes, tx: ev.tx.length, rx: ev.rx.length,
  first: out.firstTx, reply: out.firstBumbleReply, wallMs, failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  pageErrors: out.pageErrors }));
if (!out.allGreen) process.exitCode = 2;
