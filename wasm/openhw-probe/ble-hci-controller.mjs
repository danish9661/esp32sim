// Minimal H4 controller used by the BLE HCI-forwarding proofs. It speaks the same
// byte-level H4 stream an external Bumble / TCP controller would: commands from the
// guest, Command Complete / Command Status events back, and ACL data in both directions.
// It is deliberately small and explicit — every byte on the wire is visible to the proof.

export const hex = (b) => Buffer.from(b).toString('hex');
export const unhex = (s) => Uint8Array.from(Buffer.from(s, 'hex'));
export const opcode = (p) => p[1] | (p[2] << 8);
export const commandComplete = (op, params = [0]) => Uint8Array.from([4, 14, 3 + params.length, 1, op & 255, op >> 8, ...params]);
export const commandStatus = (op, status = 0) => Uint8Array.from([4, 15, 4, status, 1, op & 255, op >> 8]);

const COMMANDS = (() => {
  const m = {
    0x0c03: [0],                                        // Reset
    0x1001: [0, 8, 0, 0, 8, 0xff, 0xff, 0, 0],          // Read Local Version Information
    0x1003: [0, 0, 0, 0, 0, 0x40, 0, 0, 0x80],
    0x0c14: null,         // Read Local Features
    0x1005: [0, 0xfb, 0, 0, 8, 0, 0, 0],                // Read Buffer Size
    0x0c14: [0, ...Array(248).fill(0)],                 // Read Local Name (248-byte name)
    0x1009: [0, 1, 0, 0, 0x49, 0x53, 2],                // Read BD_ADDR
    0x2002: [0, 0xfb, 0, 8],                            // LE Read Buffer Size
    0x2003: [0, 0x40, 0, 0, 0, 0, 0, 0, 0],             // LE Read Local Features (LL Privacy)
    0x2007: [0, 0],                                     // LE Read Advertising TX Power
    0x200f: [0, 8],                                     // LE Read Filter Accept List Size
    0x2018: [0, 1, 2, 3, 4, 5, 6, 7, 8],               // LE Rand
    0x202a: [0, 10],                                    // LE Read Resolving List Size
    0x2015: [0, 1, 0, 0xff, 0xff, 0xff, 0xff, 0x1f],   // LE Read Channel Map
    0x1405: [0, 1, 0, 0xc4],                            // Read RSSI
    0x201c: [0, 0xff, 0x07, 0, 0, 0, 0, 0, 0],          // LE Read Supported States (built-in controller's value; unknown-command here reset-loops classic Bluedroid init, §32)
  };
  const commands = Array(65).fill(0);
  for (const [octet, bits] of [[0, 0x20], [2, 0x80], [5, 0xd0], [7, 0xab], [10, 0xf0], [14, 0xf8],
      [15, 0x22], [18, 8], [22, 4], [25, 0xf7], [26, 0xff], [27, 0xff], [28, 8], [34, 0xf8],
      [35, 0x07], [39, 0x04]]) commands[octet + 1] = bits;
  m[0x1002] = commands;
  return m;
})();

// Commands the built-in controller answers with a plain success status. Unknown
// opcodes get status 1 (Unknown HCI Command), as the built-in controller does;
// answering success for an opcode the host does not know makes this NimBLE build
// restart during start-up.
const OK_COMMANDS = new Set([
  0x080f, 0x0c01, 0x0c03, 0x0c13, 0x0c14, 0x0c16, 0x0c18, 0x0c1a, 0x0c24, 0x0c2f,
  0x0c31, 0x0c33, 0x0c45, 0x0c56, 0x0c5b, 0x0c63, 0x0c6d, 0x0c7a, 0x1002,
  0x2001, 0x2005, 0x2006, 0x2008, 0x2009, 0x200a, 0x200b, 0x200c, 0x200e, 0x2010, 0x2011,
  0x2012, 0x2014, 0x2027, 0x2028, 0x2029, 0x202d, 0x202e, 0x204e, 0xfc82,
  0xfd09, 0xfd0a, 0xfd0c, 0xfd12, 0xfd16, 0xfd82,
]);

/** Answer one guest H4 packet with zero or more H4 packets for the guest. */
let localName = Array(248).fill(0);
export function answer(packet) {
  if (packet[0] !== 1 || packet.length < 4 || packet.length !== 4 + packet[3]) return [];
  const op = opcode(packet), p = packet.slice(4);
  if (op === 0x0C13) localName = [...p, ...Array(248 - p.length).fill(0)].slice(0, 248);
  if (op === 0x1004) {
    // Read Local Extended Features is page-dependent: match the built-in
    // controller (esp-soc/src/ble.rs READ_LOCAL_EXTENDED_FEATURES): max page
    // is 1, page 1 features are [2,0,...], and page > 1 is an Invalid HCI
    // Command Parameters error. Answering page 1 with a copy of page 0 makes
    // classic Bluedroid skip its LE bring-up and stall after 0x2008/0x2009
    // without ever sending LE Set Advertising Enable (see
    // OPENHW_INTEGRATION.md §32; ble-hci-classic-plain-proof.mjs).
    if (p[0] > 1) return [commandComplete(op, [0x12])];
    const feats = p[0] === 0 ? [0, 0, 0, 0, 0x40, 0, 0, 0x80] : [2, 0, 0, 0, 0, 0, 0, 0];
    return [commandComplete(op, [0, p[0], 1, ...feats])];
  }
  let params = COMMANDS[op];
  if (op === 0x0C14) params = [0, ...localName];
  if (op === 0x200d) return [commandStatus(op)];   // LE Create Connection
  if (!params) params = [OK_COMMANDS.has(op) ? 0 : 1];
  return [commandComplete(op, params)];
}

/**
 * Deterministic log-distance RSSI, clamped to the HCI Advertising Report range.
 * This is a *model value* for a page-side controller to put in an H4 report;
 * it is not an RF measurement and says nothing about timing, propagation,
 * interference, antennas or a real radio.
 */
export function rssiFromPathLoss(distanceM, txPowerDbm = 0, exponent = 2) {
  if (!(distanceM > 0) || !Number.isFinite(distanceM)) throw new Error('distance must be positive and finite');
  return Math.max(-127, Math.min(20, Math.round(txPowerDbm - 10 * exponent * Math.log10(distanceM))));
}
/**
 * Deterministic two-ray ground-reflection fading on top of `rssiFromPathLoss`.
 * This is a *numerical channel model*, not RF physics: no spectrum, noise,
 * interference, fading statistics, antenna pattern or packet timing is built.
 * The reflection phase is computed from antenna heights and wavelength so the
 * result is reproducible and shows constructive/destructive nulls.
 */
export function rssiWithFading(distanceM, {
  frequencyHz = 2.44e9, txPowerDbm = 0, exponent = 2, reflection = 0.45,
  heightTx = 1.5, heightRx = 1.2, phaseOffset = 0,
} = {}) {
  if (!(distanceM > 0) || !Number.isFinite(distanceM)) throw new Error('distance must be positive and finite');
  const lambda = 299792458 / frequencyHz;
  const phase = (4 * Math.PI * heightTx * heightRx) / (lambda * distanceM) + phaseOffset;
  const real = 1 + reflection * Math.cos(phase);
  const imag = reflection * Math.sin(phase);
  const gain = real * real + imag * imag;
  const rssi = rssiFromPathLoss(distanceM, txPowerDbm, exponent) + 10 * Math.log10(Math.max(gain, 1e-9));
  return Math.max(-127, Math.min(20, Math.round(rssi)));
}

/** LE Advertising Report event (0x3e subevent 2) with one advertiser. */
export function leAdvertisingReport({ addr = [1, 0, 0, 0x49, 0x53, 2], addrType = 1, data = [], rssi = -60 } = {}) {
  const p = [2, 1, 0, addrType, ...addr, data.length, ...data, rssi & 255];
  return Uint8Array.from([4, 0x3e, p.length, ...p]);
}

/** LE Connection Complete (event 0x3e), handle 1, public peer address in HCI order. */
export function leConnectionComplete(status = 0, handle = 1, addr = [2, 0, 0, 0x49, 0x53, 2]) {
  // LE Connection Complete: subevent, status, handle, role (1 = peripheral),
  // address type, address, interval, latency, timeout, clock accuracy.
  const p = [1, status, handle & 255, handle >> 8, 1, 0, ...addr, 24, 0, 0, 0, 0xf4, 1, 0];
  return Uint8Array.from([4, 0x3e, p.length, ...p]);
}
/** Number Of Completed Packets (event 0x13): one credit for handle 1. */
export const aclCredit = () => Uint8Array.from([4, 0x13, 5, 1, 1, 0, 1, 0]);
/** Build a complete (unfragmented) ACL H4 packet from an L2CAP PDU on CID 4. */
export function aclPdu(pdu, cid = 4, handle = 1, flags = 0x20) {
  const data = [pdu.length & 255, pdu.length >> 8, cid & 255, cid >> 8, ...pdu];
  return Uint8Array.from([2, handle & 255, flags, data.length & 255, data.length >> 8, ...data]);
}
/** Parse an H4 ACL packet from the guest into {handle, flags, pdu, cid}. */
export function parseAcl(p) {
  if (p[0] !== 2 || p.length < 9) return null;
  const n = p[3] | (p[4] << 8);
  if (n !== p.length - 5) return null;
  return { handle: p[1] | ((p[2] & 0x0f) << 8), flags: p[2] >> 4, cid: p[7] | (p[8] << 8), pdu: Array.from(p.slice(9)) };
}
