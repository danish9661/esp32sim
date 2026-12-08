// Durable regression: BLE forwarded HCI in PLAIN external mode (WASM ABI
// esp32sim_ble_forward_mode 1 = esp-soc Session mode 0) against a real Bumble
// controller/host, on every chip with a NimBLE ble-server fixture (C3, S3, C6).
// The built-in virtual controller must answer nothing: Bumble owns the
// controller, pairing (SC JustWorks + LTK handshake + HCI encryption change)
// and GATT read/write/read-back. Exits non-zero if any chip fails.
//   node wasm/openhw-probe/ble-hci-bumble-plain-proof.mjs [s3|c3|c6 ...]
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const chips = process.argv.slice(2).length ? process.argv.slice(2) : ['c3', 's3', 'c6'];
const results = [];
for (const chip of chips) {
  const r = spawnSync(process.execPath, [path.join(here, 'ble-hci-bumble-proof.mjs'), chip],
    { stdio: 'inherit', timeout: 240_000 });
  results.push({ chip, exit: r.status });
  console.log(`plain-mode Bumble proof ${chip}: exit ${r.status}`);
}
const failed = results.filter((r) => r.exit !== 0);
console.log(JSON.stringify({ ok: failed.length === 0, results }));
if (failed.length) process.exitCode = 2;
