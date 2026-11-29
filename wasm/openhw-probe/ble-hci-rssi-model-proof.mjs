// Bounded RF-adjacent model: a deterministic log-distance RSSI carried in a
// valid HCI LE Advertising Report on the forwarded H4 stream. This is NOT RF
// physics: no emissions, timing, interference or antenna effects are modeled,
// and no BR/EDR controller is registered.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { rssiFromPathLoss, rssiWithFading, leAdvertisingReport, hex } from './ble-hci-controller.mjs';
import { rootDir } from './ble-hci-runner.mjs';

const fading = [0.5, 1, 2, 3, 5, 8, 10, 20].map((distanceM) => ({
  distanceM, plain: rssiFromPathLoss(distanceM, 0, 2), twoRay: rssiWithFading(distanceM),
}));
const samples = [0.1, 1, 2, 5, 10, 100].map((distanceM) => ({
  distanceM, txPowerDbm: 0, exponent: 2,
  rssi: rssiFromPathLoss(distanceM, 0, 2),
  withTxPower4: rssiFromPathLoss(distanceM, 4, 2),
}));
const report = leAdvertisingReport({ addr: [4, 3, 2, 1, 0xaa, 0xc4], addrType: 0,
  data: [2, 1, 6, 5, 9, 0x54, 0x68, 0x65, 0x72, 0x6d, 0x6f], rssi: samples[2].rssi });
const expected = '043e170201000004030201aac40b0201060509546865726d6f' + (samples[2].rssi & 255).toString(16).padStart(2, '0');
const checks = {
  deterministic: samples.every((s) => s.rssi === rssiFromPathLoss(s.distanceM, 0, 2)),
  monotonic: samples.every((s, i) => i === 0 || s.rssi <= samples[i - 1].rssi),
  range: samples.every((s) => s.rssi >= -127 && s.rssi <= 20),
  txPowerOffset: samples.filter((s) => s.distanceM >= 1).every((s) => s.withTxPower4 - s.rssi === 4),
  validH4Report: hex(report) === expected,
  positiveDistanceRequired: (() => { try { rssiFromPathLoss(0); return false; } catch { return true; } })(),
  fadingDeterministic: fading.every((f) => f.twoRay === rssiWithFading(f.distanceM)),
  fadingInRange: fading.every((f) => f.twoRay >= -127 && f.twoRay <= 20),
  fadingShowsMultipathNulls: fading.some((f) => Math.abs(f.twoRay - f.plain) >= 3),
};
const ev = {
  model: 'RSSI = clamp(-127..20, txPowerDbm - 10 * exponent * log10(distanceM))',
  samples, fading, reportHex: hex(report), expectedHex: expected,
  notModeled: [
    'no RF emissions, spectrum, modulation, noise, interference, antenna pattern or stochastic fading statistics',
    'the two-ray term is a deterministic geometric reflection, not measured propagation',
    'no advertising/connection timing derived from distance or fading',
    'no BR/EDR link manager, inquiry, SCO or SDP; no BR/EDR controller is registered',
  ],
  brEdrMinimumCommandSetDocumented: [
    'HCI Inquiry (0x0401) + Inquiry Cancel (0x0402) for device discovery',
    'HCI Create Connection (0x0405) and Accept Connection Request (0x0409) for ACL links',
    'HCI Read Remote Supported Features (0x0411) / Read Remote Version (0x041d)',
    'HCI Write Scan Enable (0x0c1a), HCI Authentication Requested (0x0405 OGF1) and link-key events for pairing',
    'SCO: HCI Setup Synchronous Connection (0x0428); SDP runs over L2CAP CID 0x0001',
  ],
  checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(rootDir, 'wasm/openhw-rssi-model-evidence.json'), JSON.stringify(ev, null, 2));
console.log(JSON.stringify({ ok: ev.allGreen, rssi: samples.map((s) => [s.distanceM, s.rssi]), report: ev.reportHex }));
if (!ev.allGreen) process.exitCode = 2;
